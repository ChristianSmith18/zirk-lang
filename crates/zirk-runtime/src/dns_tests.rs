//! Queries against local fixture resolvers: plain, over TLS and over HTTPS,
//! with signed zones built here and dated by an injected clock.

use super::*;

use std::sync::atomic::AtomicBool;

use hickory_net::proto::dnssec::crypto::Ed25519SigningKey;
use hickory_net::proto::dnssec::rdata::{DNSKEY, DNSSECRData, DS, NSEC, RRSIG};
use hickory_net::proto::dnssec::{DigestType, DnssecSigner, SigningKey};
use hickory_net::proto::rr::rdata::{A, AAAA, CNAME, MX, NS, PTR, SOA, SRV, TXT};
use hickory_net::proto::rr::{DNSClass, RecordSet};

/// The date every signature is made around.
const NOW: u64 = 1_900_000_000;

#[derive(Debug)]
struct Fixed;
impl Clock for Fixed {
    fn now() -> u64 {
        NOW
    }
}

/// Past the end of every signature.
#[derive(Debug)]
struct Later;
impl Clock for Later {
    fn now() -> u64 {
        NOW + 400 * 86_400
    }
}

fn name(text: &str) -> Name {
    Name::from_ascii(text).unwrap()
}

fn record(owner: &str, ttl: u32, data: RData) -> Record {
    Record::from_rdata(name(owner), ttl, data)
}

fn address(owner: &str, last: u8) -> Record {
    record(owner, 120, RData::A(A::new(192, 0, 2, last)))
}

fn soa(owner: &str, minimum: u32) -> Record {
    record(
        owner,
        600,
        RData::SOA(SOA::new(
            name("ns.test."),
            name("admin.test."),
            1,
            600,
            600,
            600,
            minimum,
        )),
    )
}

struct Zone {
    signer: DnssecSigner,
    public: hickory_net::proto::dnssec::PublicKeyBuf,
    name: Name,
}

impl Zone {
    fn new(apex: &str) -> Self {
        let pkcs8 = Ed25519SigningKey::generate_pkcs8().unwrap();
        let key = Ed25519SigningKey::from_pkcs8(&pkcs8).unwrap();
        let public = key.to_public_key().unwrap();
        let signer = DnssecSigner::new(
            DNSKEY::from_key(&public),
            Box::new(key),
            name(apex),
            Duration::from_secs(30 * 86_400),
        );
        Self {
            signer,
            public,
            name: name(apex),
        }
    }

    /// `records` with their signature, made `age` days before [`NOW`].
    fn signed_at(&self, records: &[Record], age: u64) -> Vec<Record> {
        let first = &records[0];
        let mut set = RecordSet::new(first.name.clone(), first.record_type(), 0);
        for record in records {
            set.insert(record.clone(), 0);
        }
        let inception =
            time::OffsetDateTime::from_unix_timestamp((NOW - age * 86_400) as i64).unwrap();
        let rrsig = RRSIG::from_rrset(&set, DNSClass::IN, inception, &self.signer).unwrap();
        let mut signed = records.to_vec();
        signed.push(Record::from_rdata(
            first.name.clone(),
            first.ttl,
            RData::DNSSEC(DNSSECRData::RRSIG(rrsig)),
        ));
        signed
    }

    fn signed(&self, records: &[Record]) -> Vec<Record> {
        self.signed_at(records, 1)
    }

    fn keys(&self) -> Vec<Record> {
        self.signed(&[Record::from_rdata(
            self.name.clone(),
            600,
            RData::DNSSEC(DNSSECRData::DNSKEY(DNSKEY::from_key(&self.public))),
        )])
    }

    fn delegation_signer(&self) -> Record {
        let ds = DS::from_key(&self.public, &self.name, DigestType::SHA256).unwrap();
        Record::from_rdata(self.name.clone(), 600, RData::DNSSEC(DNSSECRData::DS(ds)))
    }

    fn next_secure(&self, owner: &str, next: &str, types: &[RecordType]) -> Vec<Record> {
        let mut covered = types.to_vec();
        covered.extend([RecordType::RRSIG, RecordType::NSEC]);
        self.signed(&[record(
            owner,
            600,
            RData::DNSSEC(DNSSECRData::NSEC(NSEC::new(name(next), covered))),
        )])
    }

    fn start_of_authority(&self) -> Vec<Record> {
        self.signed(&[soa(&self.name.to_ascii(), 60)])
    }
}

#[derive(Clone, Default)]
struct Response {
    answers: Vec<Record>,
    authorities: Vec<Record>,
    missing: bool,
}

/// What the fixture answers; anything else is an empty `NoError`.
#[derive(Default)]
struct Table(HashMap<(String, RecordType), Response>);

impl Table {
    fn answer(&mut self, owner: &str, kind: RecordType, answers: Vec<Record>) {
        self.0.entry((owner.to_owned(), kind)).or_default().answers = answers;
    }

    fn negative(&mut self, owner: &str, kind: RecordType, authorities: Vec<Record>, missing: bool) {
        self.0.insert(
            (owner.to_owned(), kind),
            Response {
                answers: Vec::new(),
                authorities,
                missing,
            },
        );
    }

    fn respond(&self, request: &[u8]) -> Vec<u8> {
        let request = Message::from_vec(request).unwrap();
        let query = request.queries[0].clone();
        let key = (query.name.to_lowercase().to_ascii(), query.query_type);
        let found = self.0.get(&key).cloned().unwrap_or_default();
        let mut response = Message::response(request.metadata.id, request.metadata.op_code);
        response.add_query(query);
        // Every response claims to have been validated; nothing may rely on it.
        response.metadata.authentic_data = true;
        response.metadata.recursion_available = true;
        if found.missing {
            response.metadata.response_code = ResponseCode::NXDomain;
        }
        response.insert_answers(found.answers);
        response.insert_authorities(found.authorities);
        response.to_vec().unwrap()
    }
}

/// The signed tree: `test.` anchors it, `sub.test.` is delegated with a `DS`
/// record and `open.test.` without one.
fn signed_world() -> (Table, Arc<TrustAnchors>) {
    let root = Zone::new(".");
    let test = Zone::new("test.");
    let sub = Zone::new("sub.test.");
    let mut table = Table::default();
    table.answer(".", RecordType::DNSKEY, root.keys());
    table.answer(
        "test.",
        RecordType::DS,
        root.signed(&[test.delegation_signer()]),
    );
    table.answer("test.", RecordType::DNSKEY, test.keys());
    table.answer(
        "a.test.",
        RecordType::A,
        test.signed(&[address("a.test.", 1)]),
    );

    let mut tampered = test.signed(&[address("bad.test.", 2)]);
    tampered[0] = address("bad.test.", 66);
    table.answer("bad.test.", RecordType::A, tampered);
    table.answer(
        "old.test.",
        RecordType::A,
        test.signed_at(&[address("old.test.", 3)], 90),
    );
    table.answer(
        "stripped.test.",
        RecordType::A,
        vec![address("stripped.test.", 4)],
    );

    table.answer(
        "sub.test.",
        RecordType::DS,
        test.signed(&[sub.delegation_signer()]),
    );
    table.answer("sub.test.", RecordType::DNSKEY, sub.keys());
    table.answer(
        "www.sub.test.",
        RecordType::A,
        sub.signed(&[address("www.sub.test.", 5)]),
    );

    // The zone cut a validator looks for above an unsigned record.
    table.answer(
        "open.test.",
        RecordType::NS,
        vec![record(
            "open.test.",
            600,
            RData::NS(NS(name("ns.open.test."))),
        )],
    );
    let mut no_delegation = test.start_of_authority();
    no_delegation.extend(test.next_secure("open.test.", "stripped.test.", &[RecordType::NS]));
    table.negative("open.test.", RecordType::DS, no_delegation.clone(), false);
    table.answer(
        "www.open.test.",
        RecordType::A,
        vec![address("www.open.test.", 6)],
    );
    table.negative(
        "www.open.test.",
        RecordType::DS,
        vec![soa("open.test.", 60)],
        false,
    );

    // `missing.test.` falls between `a.test.` and `old.test.`, and no wildcard
    // fits between the apex and `a.test.`.
    let mut absent = test.start_of_authority();
    absent.extend(test.next_secure("a.test.", "old.test.", &[RecordType::A]));
    absent.extend(test.next_secure("test.", "a.test.", &[RecordType::SOA, RecordType::DNSKEY]));
    table.negative("missing.test.", RecordType::A, absent, true);

    let mut no_data = test.start_of_authority();
    no_data.extend(test.next_secure("a.test.", "old.test.", &[RecordType::A]));
    table.negative("a.test.", RecordType::MX, no_data, false);

    let mut anchors = TrustAnchors::empty();
    anchors.insert(&root.public);
    (table, Arc::new(anchors))
}

/// Unsigned records of every type.
#[allow(deprecated)] // The checked constructors take no empty strings.
fn plain_world() -> Table {
    let mut table = Table::default();
    table.answer(
        "host.example.",
        RecordType::A,
        vec![address("host.example.", 10)],
    );
    table.answer(
        "host.example.",
        RecordType::AAAA,
        vec![record(
            "host.example.",
            60,
            RData::AAAA(AAAA("2001:db8::7".parse().unwrap())),
        )],
    );
    let mail = |preference, host: &str| {
        record(
            "host.example.",
            60,
            RData::MX(MX::new(preference, name(host))),
        )
    };
    table.answer(
        "host.example.",
        RecordType::MX,
        vec![mail(20, "backup.example."), mail(10, "mail.example.")],
    );
    table.answer(
        "host.example.",
        RecordType::TXT,
        vec![record(
            "host.example.",
            60,
            RData::TXT(TXT::from_bytes(vec![b"v=1", b"\xff\x00", b""])),
        )],
    );
    table.answer(
        "_sip._tcp.example.",
        RecordType::SRV,
        vec![record(
            "_sip._tcp.example.",
            60,
            RData::SRV(SRV::new(1, 2, 5060, name("host.example."))),
        )],
    );
    table.answer(
        "10.2.0.192.in-addr.arpa.",
        RecordType::PTR,
        vec![record(
            "10.2.0.192.in-addr.arpa.",
            60,
            RData::PTR(PTR(name("host.example."))),
        )],
    );
    let alias = |owner: &str, target: &str| record(owner, 60, RData::CNAME(CNAME(name(target))));
    // The server follows one step only; the client asks for the rest.
    table.answer(
        "alias.example.",
        RecordType::A,
        vec![alias("alias.example.", "host.example.")],
    );
    table.answer(
        "alias.example.",
        RecordType::CNAME,
        vec![alias("alias.example.", "host.example.")],
    );
    table.answer(
        "loop.example.",
        RecordType::A,
        vec![
            alias("loop.example.", "pool.example."),
            alias("pool.example.", "loop.example."),
        ],
    );
    let chain: Vec<Record> = (0..10)
        .map(|step| {
            alias(
                &format!("c{step}.example."),
                &format!("c{}.example.", step + 1),
            )
        })
        .collect();
    table.answer("c0.example.", RecordType::A, chain);
    table.answer(
        "many.example.",
        RecordType::A,
        (0..40).map(|last| address("many.example.", last)).collect(),
    );
    table.negative(
        "gone.example.",
        RecordType::A,
        vec![soa("example.", 45)],
        true,
    );
    table.negative(
        "host.example.",
        RecordType::NS,
        vec![soa("example.", 45)],
        false,
    );
    table.answer(
        "delegated.example.",
        RecordType::NS,
        vec![record(
            "delegated.example.",
            60,
            RData::NS(NS(name("ns.test."))),
        )],
    );
    table
}

struct Server_ {
    address: SocketAddr,
    seen: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Server_ {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Datagram,
    Tls,
    Https,
    /// Accepts and closes: a resolver that was lost.
    Closed,
    /// DNS over TLS answering one message per connection.
    Once,
}

fn serve(kind: Kind, table: Table) -> Server_ {
    let seen = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (ready, started) = std::sync::mpsc::channel();
    let (count, stopping) = (Arc::clone(&seen), Arc::clone(&stop));
    let thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let table = Arc::new(table);
            let stopped = async {
                while !stopping.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            if kind == Kind::Datagram {
                let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
                ready.send(socket.local_addr().unwrap()).unwrap();
                let serving = async {
                    let mut buffer = [0; 4096];
                    loop {
                        let (length, peer) = socket.recv_from(&mut buffer).await.unwrap();
                        count.fetch_add(1, Ordering::Relaxed);
                        let reply = table.respond(&buffer[..length]);
                        socket.send_to(&reply, peer).await.unwrap();
                    }
                };
                tokio::select! { () = serving => {}, () = stopped => {} }
                return;
            }
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            ready.send(listener.local_addr().unwrap()).unwrap();
            let identity = crate::network_transport::TlsServerConfig::from_der(
                vec![include_bytes!("../testdata/tls-loopback-cert.der").to_vec()],
                include_bytes!("../testdata/tls-loopback-key.der").to_vec(),
                false,
            )
            .unwrap()
            .with_alpn_protocols(vec![b"dot".to_vec(), b"h2".to_vec()]);
            let acceptor = tokio_rustls::TlsAcceptor::from(identity.rustls());
            let serving = async {
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    count.fetch_add(1, Ordering::Relaxed);
                    if kind == Kind::Closed {
                        continue;
                    }
                    let Ok(mut stream) = acceptor.accept(socket).await else {
                        continue;
                    };
                    let table = Arc::clone(&table);
                    tokio::spawn(async move {
                        if matches!(kind, Kind::Tls | Kind::Once) {
                            while let Ok(length) = stream.read_u16().await {
                                let mut request = vec![0; usize::from(length)];
                                if stream.read_exact(&mut request).await.is_err() {
                                    return;
                                }
                                let reply = table.respond(&request);
                                let _ = stream.write_u16(reply.len() as u16).await;
                                let _ = stream.write_all(&reply).await;
                                let _ = stream.flush().await;
                                if kind == Kind::Once {
                                    let _ = stream.shutdown().await;
                                    return;
                                }
                            }
                            return;
                        }
                        let mut connection = h2::server::handshake(stream).await.unwrap();
                        while let Some(Ok((request, mut respond))) = connection.accept().await {
                            let table = Arc::clone(&table);
                            tokio::spawn(async move {
                                assert_eq!(request.uri().path(), "/dns-query");
                                let mut body = request.into_body();
                                let mut bytes = Vec::new();
                                while let Some(Ok(chunk)) = body.data().await {
                                    bytes.extend_from_slice(&chunk);
                                }
                                let reply = table.respond(&bytes);
                                let mut stream = respond
                                    .send_response(http::Response::new(()), false)
                                    .unwrap();
                                stream.send_data(reply.into(), true).unwrap();
                            });
                        }
                    });
                }
            };
            tokio::select! { () = serving => {}, () = stopped => {} }
        });
    });
    Server_ {
        address: started.recv().unwrap(),
        seen,
        stop,
        thread: Some(thread),
    }
}

const ROOT: &[u8] = include_bytes!("../testdata/tls-loopback-root.der");

fn resolver(server: Server, policy: Policy) -> Resolver {
    static NEXT: AtomicUsize = AtomicUsize::new(1_000);
    Resolver {
        id: NEXT.fetch_add(1, Ordering::Relaxed) as u64,
        server,
        policy,
        root: Some(ROOT.to_vec()),
    }
}

fn plain_resolver(server: &Server_, policy: Policy) -> Resolver {
    resolver(Server::Plain(server.address), policy)
}

fn grant(origins: &[String]) -> EffectiveNetworkGrant {
    EffectiveNetworkGrant::from_verified_scopes(origins.to_vec(), []).unwrap()
}

struct Harness {
    cache: Mutex<Cache>,
    anchors: Arc<TrustAnchors>,
    runtime: tokio::runtime::Runtime,
}

impl Harness {
    fn new(anchors: Arc<TrustAnchors>) -> Self {
        Self {
            cache: Mutex::default(),
            anchors,
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        }
    }

    fn unsigned() -> Self {
        Self::new(Arc::new(TrustAnchors::empty()))
    }

    fn ask_with<C: Clock>(
        &self,
        resolver: &Resolver,
        name: &str,
        kind: RecordType,
        grant: &EffectiveNetworkGrant,
        now: Instant,
    ) -> Result<Answer, ResolveError> {
        self.runtime.block_on(resolve_with::<C>(
            resolver,
            name,
            kind,
            grant,
            Environment {
                anchors: Arc::clone(&self.anchors),
                cache: &self.cache,
                now,
                clock: PhantomData,
            },
        ))
    }

    fn ask(
        &self,
        resolver: &Resolver,
        name: &str,
        kind: RecordType,
    ) -> Result<Answer, ResolveError> {
        let origins: Vec<String> = resolver.server.origin().into_iter().collect();
        self.ask_with::<Fixed>(resolver, name, kind, &grant(&origins), Instant::now())
    }
}

fn v4(last: u8) -> Data {
    Data::Address(IpAddr::from([192, 0, 2, last]))
}

#[test]
fn every_record_type_is_returned_typed() {
    let server = serve(Kind::Datagram, plain_world());
    let harness = Harness::unsigned();
    let resolver = plain_resolver(&server, Policy::Off);
    let records = |name: &str, kind| harness.ask(&resolver, name, kind).unwrap().records;

    assert_eq!(records("host.example", RecordType::A), [v4(10)]);
    assert_eq!(
        records("host.example", RecordType::AAAA),
        [Data::Address("2001:db8::7".parse().unwrap())]
    );
    let mx = |preference, exchange: &str| Data::Mx {
        preference,
        exchange: exchange.to_owned(),
    };
    assert_eq!(
        records("host.example", RecordType::MX),
        [mx(10, "mail.example"), mx(20, "backup.example")]
    );
    assert_eq!(
        records("host.example", RecordType::TXT),
        [Data::Txt(vec![b"v=1".to_vec(), vec![0xff, 0], Vec::new()])]
    );
    assert_eq!(
        records("_sip._tcp.example", RecordType::SRV),
        [Data::Srv {
            priority: 1,
            weight: 2,
            port: 5060,
            target: "host.example".to_owned()
        }]
    );
    assert_eq!(
        records(
            &reverse_name("192.0.2.10".parse().unwrap()),
            RecordType::PTR
        ),
        [Data::Name("host.example".to_owned())]
    );
    assert_eq!(
        records("alias.example", RecordType::CNAME),
        [Data::Name("host.example".to_owned())]
    );
    assert_eq!(records("alias.example", RecordType::A), [v4(10)]);
    assert_eq!(
        harness
            .ask(&resolver, "host.example", RecordType::A)
            .unwrap()
            .security,
        Security::Unchecked
    );
}

#[test]
fn absence_loops_and_oversized_answers_are_told_apart() {
    let server = serve(Kind::Datagram, plain_world());
    let harness = Harness::unsigned();
    let resolver = plain_resolver(&server, Policy::Off);
    let ask = |name: &str| harness.ask(&resolver, name, RecordType::A);

    assert_eq!(ask("gone.example"), Err(ResolveError::NameNotFound));
    let empty = harness
        .ask(&resolver, "host.example", RecordType::NS)
        .unwrap();
    assert!(empty.records.is_empty());
    assert_eq!(empty.ttl, 45);
    assert_eq!(ask("loop.example"), Err(ResolveError::AliasLimit));
    assert_eq!(ask("c0.example"), Err(ResolveError::AliasLimit));
    assert_eq!(ask("many.example"), Err(ResolveError::AnswerLimit));
}

#[test]
fn a_signed_chain_is_secure_and_anything_else_is_named() {
    let (table, anchors) = signed_world();
    let server = serve(Kind::Datagram, table);
    let harness = Harness::new(anchors);
    let report = plain_resolver(&server, Policy::Report);
    let require = plain_resolver(&server, Policy::Require);
    let ask = |resolver: &Resolver, name: &str| harness.ask(resolver, name, RecordType::A);

    for (name, last) in [("a.test", 1), ("www.sub.test", 5)] {
        for resolver in [&report, &require] {
            let answer = ask(resolver, name).unwrap();
            assert_eq!(answer.security, Security::Secure, "{name}");
            assert_eq!(answer.records, [v4(last)]);
        }
    }
    // A changed record, an expired signature, and a signature removed by a
    // resolver that still claims to have validated.
    for name in ["bad.test", "old.test", "stripped.test"] {
        for resolver in [&report, &require] {
            assert_eq!(ask(resolver, name), Err(ResolveError::Bogus), "{name}");
        }
    }
    let open = ask(&report, "www.open.test").unwrap();
    assert_eq!(open.security, Security::Insecure);
    assert_eq!(ask(&require, "www.open.test"), Err(ResolveError::NotSecure));
}

#[test]
fn absence_is_validated_too() {
    let (table, anchors) = signed_world();
    let server = serve(Kind::Datagram, table);
    let harness = Harness::new(anchors);
    let require = plain_resolver(&server, Policy::Require);

    assert_eq!(
        harness.ask(&require, "missing.test", RecordType::A),
        Err(ResolveError::NameNotFound)
    );
    let no_data = harness.ask(&require, "a.test", RecordType::MX).unwrap();
    assert!(no_data.records.is_empty());
    assert_eq!(no_data.security, Security::Secure);
}

#[test]
fn the_date_and_the_anchor_decide_the_classification() {
    let (table, anchors) = signed_world();
    let server = serve(Kind::Datagram, table);
    let dated = Harness::new(anchors);
    let report = plain_resolver(&server, Policy::Report);
    assert_eq!(
        dated.ask_with::<Later>(
            &report,
            "a.test",
            RecordType::A,
            &grant(&[]),
            Instant::now()
        ),
        Err(ResolveError::Bogus)
    );

    let unanchored = Harness::unsigned();
    let answer = unanchored.ask(&report, "a.test", RecordType::A).unwrap();
    assert_eq!(answer.security, Security::Indeterminate);
    let require = plain_resolver(&server, Policy::Require);
    assert_eq!(
        unanchored.ask(&require, "a.test", RecordType::A),
        Err(ResolveError::NotSecure)
    );
}

#[test]
fn cached_answers_expire_and_stay_with_their_resolver_and_policy() {
    let server = serve(Kind::Datagram, plain_world());
    let harness = Harness::unsigned();
    let resolver = plain_resolver(&server, Policy::Off);
    let none = grant(&[]);
    let start = Instant::now();
    let at = |resolver: &Resolver, seconds: u64, name: &str| {
        harness.ask_with::<Fixed>(
            resolver,
            name,
            RecordType::A,
            &none,
            start + Duration::from_secs(seconds),
        )
    };
    let seen = || server.seen.load(Ordering::Relaxed);

    assert_eq!(at(&resolver, 0, "host.example").unwrap().ttl, 120);
    assert_eq!(at(&resolver, 100, "host.example").unwrap().ttl, 20);
    assert_eq!(seen(), 1);
    at(&resolver, 120, "host.example").unwrap();
    assert_eq!(seen(), 2);
    // Absence lives for the zone's negative lifetime.
    assert_eq!(
        at(&resolver, 0, "gone.example"),
        Err(ResolveError::NameNotFound)
    );
    assert_eq!(
        at(&resolver, 44, "gone.example"),
        Err(ResolveError::NameNotFound)
    );
    assert_eq!(seen(), 3);
    assert_eq!(
        at(&resolver, 45, "gone.example"),
        Err(ResolveError::NameNotFound)
    );
    assert_eq!(seen(), 4);
    // Neither another resolver value nor another policy sees the entry.
    let other = plain_resolver(&server, Policy::Off);
    at(&other, 121, "host.example").unwrap();
    assert_eq!(seen(), 5);
    let mut report = resolver.clone();
    report.policy = Policy::Report;
    let _ = at(&report, 121, "host.example");
    assert!(seen() > 5);
}

#[test]
fn a_negative_reply_without_records_proves_nothing() {
    assert_eq!(absence_proofs(&[], None), [Proof::Indeterminate]);
    assert_eq!(absence_proofs(&[], Some(Proof::Insecure)), []);
    let mut authority = soa("test.", 60);
    authority.proof = Proof::Secure;
    assert_eq!(absence_proofs(&[authority], None), [Proof::Secure]);
}

#[test]
#[allow(deprecated)]
fn empty_text_strings_count_towards_the_limits() {
    let text = RData::TXT(TXT::from_bytes(vec![b""; 1_000]));
    let (data, size) = data_of(&text).unwrap();
    assert!(size >= 1_000 * size_of::<Vec<u8>>());
    assert!(record_bytes(&data) >= size);
}

#[test]
fn the_cache_is_bounded_in_entries_and_bytes() {
    let mut cache = Cache::default();
    let now = Instant::now();
    let key = |index: usize| Key {
        resolver: 1,
        server: Server::System,
        policy: Policy::Off,
        root: None,
        name: format!("n{index}.example"),
        record_type: 1,
    };
    let answer = |bytes: usize| Answer {
        records: vec![Data::Txt(vec![vec![0; bytes]])],
        security: Security::Unchecked,
        ttl: 60,
        exists: true,
    };
    for index in 0..MAX_CACHE_ENTRIES + 10 {
        cache.insert(key(index), answer(8), now);
    }
    assert_eq!(cache.entries.len(), MAX_CACHE_ENTRIES);
    assert!(cache.get(&key(0), now).is_none());
    for index in 0..100 {
        cache.insert(key(10_000 + index), answer(32 * 1024), now);
    }
    assert!(cache.bytes <= MAX_CACHE_BYTES);
    assert_eq!(
        cache.bytes,
        cache
            .entries
            .values()
            .map(|entry| entry.bytes)
            .sum::<usize>()
    );
}

#[test]
fn an_encrypted_resolver_answers_over_tls_and_https() {
    for kind in [Kind::Tls, Kind::Https] {
        let server = serve(kind, plain_world());
        let harness = Harness::unsigned();
        let endpoint = endpoint(kind, server.address);
        let resolver = resolver(endpoint, Policy::Off);
        assert_eq!(
            harness
                .ask(&resolver, "host.example", RecordType::A)
                .unwrap()
                .records,
            [v4(10)]
        );
    }
}

#[test]
fn a_signed_answer_is_validated_over_tls() {
    let (table, anchors) = signed_world();
    let server = serve(Kind::Tls, table);
    let harness = Harness::new(anchors);
    let resolver = resolver(endpoint(Kind::Tls, server.address), Policy::Require);
    assert_eq!(
        harness
            .ask(&resolver, "www.sub.test", RecordType::A)
            .unwrap()
            .security,
        Security::Secure
    );
}

fn endpoint(kind: Kind, address: SocketAddr) -> Server {
    if kind == Kind::Https {
        Server::Https {
            address,
            name: "127.0.0.1".to_owned(),
            path: "/dns-query".to_owned(),
        }
    } else {
        Server::Tls {
            address,
            name: "127.0.0.1".to_owned(),
        }
    }
}

#[test]
fn a_wrong_certificate_or_a_lost_server_is_an_error_without_a_fallback() {
    for kind in [Kind::Tls, Kind::Https] {
        let harness = Harness::unsigned();
        let server = serve(kind, plain_world());
        let mut named = resolver(endpoint(kind, server.address), Policy::Off);
        if let Server::Tls { name, .. } | Server::Https { name, .. } = &mut named.server {
            *name = "other.invalid".to_owned();
        }
        assert_eq!(
            harness.ask(&named, "host.example", RecordType::A),
            Err(ResolveError::Certificate)
        );
        let mut untrusted = resolver(endpoint(kind, server.address), Policy::Off);
        untrusted.root = None;
        assert_eq!(
            harness.ask(&untrusted, "host.example", RecordType::A),
            Err(ResolveError::Certificate)
        );
        // One connection for each question, and nothing else.
        assert_eq!(server.seen.load(Ordering::Relaxed), 2);

        let lost = serve(Kind::Closed, Table::default());
        let gone = resolver(endpoint(kind, lost.address), Policy::Off);
        assert!(matches!(
            harness.ask(&gone, "host.example", RecordType::A),
            Err(ResolveError::Certificate | ResolveError::Unreachable)
        ));
        assert_eq!(lost.seen.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn the_resolvers_server_needs_consent_even_for_a_cached_name() {
    let server = serve(Kind::Tls, plain_world());
    let harness = Harness::unsigned();
    let resolver = resolver(endpoint(Kind::Tls, server.address), Policy::Off);
    let ask = |grant: &EffectiveNetworkGrant| {
        harness.ask_with::<Fixed>(
            &resolver,
            "host.example",
            RecordType::A,
            grant,
            Instant::now(),
        )
    };
    assert_eq!(ask(&grant(&[])), Err(ResolveError::PermissionDenied));
    assert_eq!(server.seen.load(Ordering::Relaxed), 0);
    ask(&grant(&[format!("tls://{}", server.address)])).unwrap();
    // Consent for the server over another protocol is not consent for this one,
    // and the cached answer does not outlive it.
    assert_eq!(
        ask(&grant(&[format!("https://{}", server.address)])),
        Err(ResolveError::PermissionDenied)
    );
}

#[test]
fn query_names_are_checked() {
    assert_eq!(query_name("Example.COM.").unwrap(), "example.com");
    assert_eq!(
        query_name("_sip._tcp.a.example").unwrap(),
        "_sip._tcp.a.example"
    );
    assert_eq!(
        query_name("bücher.example").unwrap(),
        "xn--bcher-kva.example"
    );
    for bad in ["", ".", "a..b", "a b", "a/b", "*.example"] {
        assert_eq!(query_name(bad), Err(ResolveError::InvalidName), "{bad}");
    }
    assert_eq!(
        reverse_name("2001:db8::1".parse().unwrap()),
        "1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2.ip6.arpa"
    );
}

#[test]
fn a_connection_asks_the_chosen_resolver_and_still_judges_its_answers() {
    use crate::network_transport::{DEFAULT_NETWORK_TIMEOUT, TcpStream};
    use zirk_runtime_core::network_policy::NetworkOrigin;

    let server = serve(Kind::Datagram, plain_world());
    let connect = |host: &str| {
        let origin = format!("tcp://{host}:80");
        let chosen = plain_resolver(&server, Policy::Off);
        let grant =
            Arc::new(grant(std::slice::from_ref(&origin)).with_name_resolver(chosen.chosen()));
        let found = Arc::new(Mutex::new(None));
        let seen = Arc::clone(&found);
        let origin = NetworkOrigin::parse(&origin).unwrap();
        crate::executor::Executor::new().run_with_root(move || {
            *seen.lock().unwrap() = TcpStream::connect_origin(
                origin,
                grant,
                DEFAULT_NETWORK_TIMEOUT,
                &Default::default(),
            )
            .err();
            0
        });
        *found.lock().unwrap()
    };

    // The fixture answers documentation addresses, which no name may stand for.
    assert_eq!(
        connect("host.example"),
        Some(NetworkTransportError::AddressNotAllowed)
    );
    assert_eq!(
        connect("gone.example"),
        Some(NetworkTransportError::DnsFailure)
    );
    assert!(server.seen.load(Ordering::Relaxed) >= 2);
}

#[test]
fn an_http_request_asks_the_clients_resolver() {
    use crate::http_runtime::{HttpClientPool, HttpRuntimeError, HttpTimeouts};
    use zirk_runtime_core::http_values::{Headers, HttpMethod, HttpRequestValues, Url};

    let server = serve(Kind::Datagram, plain_world());
    let chosen = plain_resolver(&server, Policy::Off);
    let origin = "http://host.example:80".to_owned();
    let grant = Arc::new(grant(std::slice::from_ref(&origin)).with_name_resolver(chosen.chosen()));
    let url = Url::parse(&format!("{origin}/")).unwrap();
    crate::executor::Executor::new().run_with_root(move || {
        let mut client = HttpClientPool::new(1, HttpTimeouts::default()).unwrap();
        let request = HttpRequestValues {
            method: HttpMethod::Get,
            method_token: "GET".to_owned(),
            url,
            headers: Headers::default(),
            body: Vec::new(),
            client: None,
            refusal: None,
            pending: None,
        };
        // Refused by the address policy, or by the transport, never answered.
        assert!(matches!(
            client.request(request, grant),
            Err(HttpRuntimeError::PermissionDenied | HttpRuntimeError::Transport)
        ));
        0
    });
    assert!(server.seen.load(Ordering::Relaxed) >= 2);
}

#[test]
fn a_revoked_name_is_not_answered_from_the_cache() {
    use zirk_runtime_core::permission_grant::{
        APPLICATION_REQUESTER, PermissionScopes, ResourceScopes,
    };

    let server = serve(Kind::Datagram, plain_world());
    let resolver = plain_resolver(&server, Policy::Off);
    let mut approved = PermissionScopes::default();
    approved.requesters.insert(
        APPLICATION_REQUESTER.to_owned(),
        ResourceScopes {
            network_connect: ["dns://host.example".to_owned()].into(),
            ..Default::default()
        },
    );
    let _serial = crate::environment::tests::GRANT_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    crate::permissions::replace_current_scopes_for_test(approved);
    crate::executor::Executor::new().run_with_root(move || {
        let ask = || query(resolver.clone(), "host.example".to_owned(), RecordType::A);
        ask().unwrap();
        crate::permissions::replace_current_scopes_for_test(PermissionScopes::default());
        assert_eq!(ask(), Err(ResolveError::PermissionDenied));
        0
    });
    assert_eq!(server.seen.load(Ordering::Relaxed), 1);
}

#[test]
fn the_messages_of_a_question_share_one_connection() {
    for kind in [Kind::Tls, Kind::Https, Kind::Once] {
        let (table, anchors) = signed_world();
        let server = serve(kind, table);
        let harness = Harness::new(anchors);
        let secure = resolver(endpoint(kind, server.address), Policy::Require);
        assert_eq!(
            harness
                .ask(&secure, "www.sub.test", RecordType::A)
                .unwrap()
                .security,
            Security::Secure
        );
        let connections = server.seen.load(Ordering::Relaxed);
        if kind == Kind::Once {
            // Reopened each time the server closed it.
            assert!(connections > 1, "{connections}");
        } else {
            assert_eq!(connections, 1);
        }
    }
}
