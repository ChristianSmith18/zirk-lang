//! `import { Net } from std.net;` names the whole package: `Net.X` and
//! `Net.TLS.X` are the declarations a direct import brings in. The qualified
//! spellings are resolved here, before parsing, so both forms are one symbol.

use zirk_lexer::{Token, TokenKind};

/// Every declaration `std.net` publishes, by module.
const MEMBERS: &[(&str, &[&str])] = &[
    (
        "address",
        &[
            "AddressClass",
            "AddressError",
            "HostName",
            "HostPortAddress",
            "IPAddress",
            "IPAddressFamily",
            "IPv4Address",
            "IPv6Address",
            "NetworkPrefix",
            "Port",
            "ScopedIPv6Address",
            "SocketAddress",
        ],
    ),
    ("cause", &["NetworkCause"]),
    ("dns", &["DNS", "DNSError"]),
    (
        "interfaces",
        &[
            "NetworkInterfaceAddress",
            "NetworkInterfaceError",
            "NetworkInterfaceStatus",
            "NetworkInterfaces",
        ],
    ),
    (
        "local",
        &[
            "LocalError",
            "LocalListener",
            "LocalReadResult",
            "LocalResourceError",
            "LocalStaleEndpointPolicy",
            "LocalStream",
        ],
    ),
    (
        "options",
        &[
            "LocalOptions",
            "NetworkOptionError",
            "TCPListenerOptions",
            "TCPOptions",
            "TLSOptions",
            "UDPOptions",
        ],
    ),
    (
        "tcp",
        &[
            "TCPError",
            "TCPListener",
            "TCPReadResult",
            "TCPResourceError",
            "TCPStream",
        ],
    ),
    (
        "tls",
        &[
            "TLSError",
            "TLSListener",
            "TLSNegotiatedALPN",
            "TLSPeerCertificateFingerprint",
            "TLSReadResult",
            "TLSResourceError",
            "TLSStream",
        ],
    ),
    (
        "udp",
        &["UDPDatagram", "UDPError", "UDPResourceError", "UDPSocket"],
    ),
];

/// Modules also reachable through their own qualifier, as in `Net.TLS.X`.
const QUALIFIED: &[(&str, &str)] = &[("TLS", "tls")];

fn identifier(token: Option<&Token>) -> Option<&str> {
    match token.map(|token| &token.kind) {
        Some(TokenKind::Identifier(name)) => Some(name),
        _ => None,
    }
}

fn is_dot(token: Option<&Token>) -> bool {
    matches!(token.map(|token| &token.kind), Some(TokenKind::Dot))
}

/// One `import { .. } from <package>` statement, as token positions.
struct Import {
    start: usize,
    end: usize,
    /// Imported name and the name it binds.
    names: Vec<(String, String, usize)>,
    package: String,
}

fn imports(tokens: &[Token]) -> Vec<Import> {
    let mut found = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let start = index;
        index += 1;
        if !matches!(
            tokens[start].kind,
            TokenKind::Keyword(zirk_lexer::Keyword::Import)
        ) || !matches!(tokens.get(index).map(|t| &t.kind), Some(TokenKind::LBrace))
        {
            continue;
        }
        index += 1;
        let mut names = Vec::new();
        while let Some(name) = identifier(tokens.get(index)) {
            let position = index;
            let mut bound = name.to_owned();
            index += 1;
            if matches!(tokens.get(index).map(|t| &t.kind), Some(TokenKind::Arrow)) {
                let Some(alias) = identifier(tokens.get(index + 1)) else {
                    break;
                };
                bound = alias.to_owned();
                index += 2;
            }
            names.push((name.to_owned(), bound, position));
            if matches!(tokens.get(index).map(|t| &t.kind), Some(TokenKind::Comma)) {
                index += 1;
            }
        }
        if !matches!(tokens.get(index).map(|t| &t.kind), Some(TokenKind::RBrace))
            || !matches!(
                tokens.get(index + 1).map(|t| &t.kind),
                Some(TokenKind::Keyword(zirk_lexer::Keyword::From))
            )
        {
            continue;
        }
        index += 2;
        let mut package = String::new();
        while let Some(segment) = identifier(tokens.get(index)) {
            package.push_str(segment);
            index += 1;
            match tokens.get(index).map(|t| &t.kind) {
                Some(TokenKind::Dot) => package.push('.'),
                Some(TokenKind::ColonColon) => package.push_str("::"),
                _ => break,
            }
            index += 1;
        }
        if matches!(
            tokens.get(index).map(|t| &t.kind),
            Some(TokenKind::Semicolon)
        ) {
            index += 1;
        }
        found.push(Import {
            start,
            end: index,
            names,
            package,
        });
    }
    found
}

/// Rewrites the tokens of a file that imports the `Net` namespace. Other files
/// come back unchanged.
pub fn expand_std_net_namespace(tokens: Vec<Token>) -> Vec<Token> {
    let imports = imports(&tokens);
    let Some((import, qualifier, position)) = imports.iter().find_map(|import| {
        (import.package == "std.net").then_some(())?;
        import
            .names
            .iter()
            .find(|(name, _, _)| name == "Net")
            .map(|(_, bound, position)| (import, bound.clone(), *position))
    }) else {
        return tokens;
    };

    let module_of = |name: &str| {
        MEMBERS
            .iter()
            .find(|(_, members)| members.contains(&name))
            .map(|(module, _)| *module)
    };
    let already = imports
        .iter()
        .filter(|import| import.package.starts_with("std.net"))
        .flat_map(|import| import.names.iter().map(|(_, bound, _)| bound.clone()))
        .collect::<Vec<_>>();

    let mut body = Vec::with_capacity(tokens.len());
    let mut used: Vec<(&str, String)> = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if index >= import.start && index < import.end {
            index += 1;
            continue;
        }
        let qualified = identifier(tokens.get(index)) == Some(&qualifier)
            && is_dot(tokens.get(index + 1))
            && !(index > 0 && is_dot(tokens.get(index - 1)));
        if !qualified {
            body.push(tokens[index].clone());
            index += 1;
            continue;
        }
        // `Net.TLS.X` keeps only `X`, which must belong to that module.
        let submodule = QUALIFIED.iter().find(|(name, _)| {
            identifier(tokens.get(index + 2)) == Some(name) && is_dot(tokens.get(index + 3))
        });
        let member = index + if submodule.is_some() { 4 } else { 2 };
        let name = identifier(tokens.get(member));
        match name.and_then(|name| module_of(name).map(|module| (name, module))) {
            Some((name, module)) if submodule.is_none_or(|(_, expected)| *expected == module) => {
                if !already.iter().any(|bound| bound == name)
                    && !used.iter().any(|(_, seen)| seen == name)
                {
                    used.push((module, name.to_owned()));
                }
                index = member;
            }
            // Left as written, so the checker reports the unknown name.
            _ => {
                body.push(tokens[index].clone());
                index += 1;
            }
        }
    }

    // The replacement imports go where the namespace import was.
    let span = tokens[position].span;
    let token = |kind: TokenKind| Token { kind, span };
    let name = |text: &str| token(TokenKind::Identifier(text.to_owned()));
    let mut statements = Vec::new();
    let mut statement = |names: &[(String, String)], module: Option<&str>| {
        statements.push(token(TokenKind::Keyword(zirk_lexer::Keyword::Import)));
        statements.push(token(TokenKind::LBrace));
        for (imported, bound) in names {
            statements.push(name(imported));
            if imported != bound {
                statements.push(token(TokenKind::Arrow));
                statements.push(name(bound));
            }
            statements.push(token(TokenKind::Comma));
        }
        statements.pop();
        statements.push(token(TokenKind::RBrace));
        statements.push(token(TokenKind::Keyword(zirk_lexer::Keyword::From)));
        statements.push(name("std"));
        statements.push(token(TokenKind::Dot));
        statements.push(name("net"));
        if let Some(module) = module {
            statements.push(token(TokenKind::ColonColon));
            statements.push(name(module));
        }
        statements.push(token(TokenKind::Semicolon));
    };
    let others = import
        .names
        .iter()
        .filter(|(imported, _, _)| imported != "Net")
        .map(|(imported, bound, _)| (imported.clone(), bound.clone()))
        .collect::<Vec<_>>();
    if !others.is_empty() {
        statement(&others, None);
    }
    for (module, _) in MEMBERS {
        let names = used
            .iter()
            .filter(|(used_module, _)| used_module == module)
            .map(|(_, used)| (used.clone(), used.clone()))
            .collect::<Vec<_>>();
        if !names.is_empty() {
            statement(&names, Some(module));
        }
    }
    body.splice(import.start..import.start, statements);
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_lists_every_shared_declaration() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stdlib/std/net");
        for (module, members) in MEMBERS {
            let source = std::fs::read_to_string(root.join(format!("{module}.zrk"))).unwrap();
            let mut declared = source
                .lines()
                .filter_map(|line| {
                    let rest = line.strip_prefix("share ")?;
                    let (kind, rest) = rest.split_once(' ')?;
                    matches!(kind, "class" | "enum").then(|| {
                        rest.split(|c: char| !c.is_alphanumeric() && c != '_')
                            .next()
                            .unwrap()
                            .to_owned()
                    })
                })
                .collect::<Vec<_>>();
            declared.sort();
            assert_eq!(&declared, members, "{module}");
        }
        let files = std::fs::read_dir(&root).unwrap().count();
        assert_eq!(files, MEMBERS.len() + 1, "one table row per module");
    }
}
