//! Validated socket options. The Zirk `std.net::options` values travel as
//! `key=value;` text and are checked here before any socket exists.

use std::time::Duration;

/// The longest timeout or keepalive interval an option accepts.
pub(crate) const MAX_OPTION_DURATION: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_SOCKET_BUFFER: u32 = 16 * 1024 * 1024;

/// Order of the Zirk `NetworkOptionError` variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OptionError {
    InvalidTimeout,
    InvalidKeepalive,
    InvalidBufferSize,
    InvalidBacklog,
    InvalidHopLimit,
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SocketOptions {
    pub connect_timeout: Option<Duration>,
    pub handshake_timeout: Option<Duration>,
    pub read_timeout: Option<Duration>,
    pub write_timeout: Option<Duration>,
    pub no_delay: Option<bool>,
    pub keepalive: Option<Duration>,
    pub send_buffer: Option<u32>,
    pub receive_buffer: Option<u32>,
    pub backlog: Option<u32>,
    pub reuse_address: Option<bool>,
    pub broadcast: Option<bool>,
    pub multicast_hops: Option<u8>,
}

fn duration(value: &str, error: OptionError) -> Result<Duration, OptionError> {
    let milliseconds: f64 = value.parse().map_err(|_| error)?;
    if !milliseconds.is_finite() || milliseconds <= 0.0 {
        return Err(error);
    }
    let duration = Duration::try_from_secs_f64(milliseconds / 1000.0).map_err(|_| error)?;
    (!duration.is_zero() && duration <= MAX_OPTION_DURATION)
        .then_some(duration)
        .ok_or(error)
}

fn bounded(value: &str, maximum: u32, error: OptionError) -> Result<u32, OptionError> {
    let number: u64 = value.parse().map_err(|_| error)?;
    u32::try_from(number)
        .ok()
        .filter(|number| (1..=maximum).contains(number))
        .ok_or(error)
}

impl SocketOptions {
    pub(crate) fn parse(text: &str) -> Result<Self, OptionError> {
        let mut options = Self::default();
        for entry in text.split(';').filter(|entry| !entry.is_empty()) {
            let (key, value) = entry.split_once('=').ok_or(OptionError::Unknown)?;
            match key {
                "connect" => {
                    options.connect_timeout = Some(duration(value, OptionError::InvalidTimeout)?)
                }
                "handshake" => {
                    options.handshake_timeout = Some(duration(value, OptionError::InvalidTimeout)?)
                }
                "read" => {
                    options.read_timeout = Some(duration(value, OptionError::InvalidTimeout)?)
                }
                "write" => {
                    options.write_timeout = Some(duration(value, OptionError::InvalidTimeout)?)
                }
                "nodelay" => options.no_delay = Some(value == "true"),
                "keepalive" => {
                    let interval = duration(value, OptionError::InvalidKeepalive)?;
                    // Hosts count keepalive in whole seconds.
                    if interval < Duration::from_secs(1) {
                        return Err(OptionError::InvalidKeepalive);
                    }
                    options.keepalive = Some(interval);
                }
                "sendbuf" => {
                    options.send_buffer = Some(bounded(
                        value,
                        MAX_SOCKET_BUFFER,
                        OptionError::InvalidBufferSize,
                    )?)
                }
                "recvbuf" => {
                    options.receive_buffer = Some(bounded(
                        value,
                        MAX_SOCKET_BUFFER,
                        OptionError::InvalidBufferSize,
                    )?)
                }
                "backlog" => {
                    options.backlog = Some(bounded(value, 65_535, OptionError::InvalidBacklog)?)
                }
                "reuse" => options.reuse_address = Some(value == "true"),
                "broadcast" => options.broadcast = Some(value == "true"),
                "hops" => {
                    options.multicast_hops =
                        Some(bounded(value, 255, OptionError::InvalidHopLimit)? as u8)
                }
                _ => return Err(OptionError::Unknown),
            }
        }
        Ok(options)
    }

    /// Applies the host socket settings present in these options.
    pub(crate) fn apply<S>(&self, socket: &S) -> std::io::Result<()>
    where
        for<'a> socket2::SockRef<'a>: From<&'a S>,
    {
        let socket = socket2::SockRef::from(socket);
        if let Some(no_delay) = self.no_delay {
            socket.set_tcp_nodelay(no_delay)?;
        }
        if let Some(interval) = self.keepalive {
            socket.set_tcp_keepalive(
                &socket2::TcpKeepalive::new()
                    .with_time(interval)
                    .with_interval(interval),
            )?;
        }
        if let Some(size) = self.send_buffer {
            socket.set_send_buffer_size(size as usize)?;
        }
        if let Some(size) = self.receive_buffer {
            socket.set_recv_buffer_size(size as usize)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_must_be_positive_and_bounded() {
        for value in ["-1", "0", "nan", "inf", "86400001", "x"] {
            assert_eq!(
                SocketOptions::parse(&format!("read={value};")),
                Err(OptionError::InvalidTimeout),
                "{value}"
            );
        }
        let options = SocketOptions::parse("connect=100;write=86400000;").unwrap();
        assert_eq!(options.connect_timeout, Some(Duration::from_millis(100)));
        assert_eq!(options.write_timeout, Some(MAX_OPTION_DURATION));
    }

    #[test]
    fn sizes_and_backlog_are_bounded() {
        assert_eq!(
            SocketOptions::parse("sendbuf=0;"),
            Err(OptionError::InvalidBufferSize)
        );
        assert_eq!(
            SocketOptions::parse("recvbuf=16777217;"),
            Err(OptionError::InvalidBufferSize)
        );
        assert_eq!(
            SocketOptions::parse("backlog=65536;"),
            Err(OptionError::InvalidBacklog)
        );
        assert_eq!(
            SocketOptions::parse("keepalive=500;"),
            Err(OptionError::InvalidKeepalive)
        );
        assert_eq!(SocketOptions::parse("").unwrap(), SocketOptions::default());
    }

    #[test]
    fn every_socket_setting_reaches_the_socket() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let options =
            SocketOptions::parse("nodelay=true;keepalive=30000;sendbuf=65536;recvbuf=65536;")
                .unwrap();
        options.apply(&stream).unwrap();
        let socket = socket2::SockRef::from(&stream);
        assert!(socket.tcp_nodelay().unwrap());
        assert!(socket.keepalive().unwrap());
        // A host may round a buffer up, never below what was asked.
        assert!(socket.send_buffer_size().unwrap() >= 65536);
        assert!(socket.recv_buffer_size().unwrap() >= 65536);
    }
}
