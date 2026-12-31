use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::Duration;

use keel_core::prelude::*;

use crate::bytes::{StreamBytes, StreamStatus};
use crate::common::{readable, CLOSED, QUIET};

/// The most bytes in one datagram.
const LARGEST: usize = 65_507;

params! {
    pub struct UdpParams {
        listen: u32 = 0, 0..=65_535 => "Port that it receives on (0 = not connected)",
        ip: String = String::new() => "Address that it sends to, such as 192.168.1.20 (empty = it only receives)",
        port: u32 = 5000, 1..=65_535 => "Port that it sends to",
        print: bool = false => "Log everything that arrives, for testing",
    }
}

telemetry! {
    pub struct UdpTlm {
        status: String, HI "Port: {status}" => "Whether the port is open, or why not",
        received: u64 => "Bytes received",
        sent: u64 => "Bytes sent",
        unsent: u64 => "Bytes that couldn't be sent, for example because the port wasn't open",
    }
}

commands! {
    pub enum UdpCmd {
        1 Reopen => "Close the port and open it again",
    }
}

events! {
    pub enum UdpEvent {
        Cmd(UdpCmd) to self,
        SettingsChanged on UdpParams.{listen, ip, port},
        /// Someone sent this port bytes for its device.
        Write(StreamBytes) to self,
        /// A datagram arrived.
        Read(Vec<u8>),
        /// Receiving failed.
        Stopped,
        /// Time to open the port, if it isn't open.
        Check every 1 s,
    }
}

/// A UDP port. Each `StreamBytes` is one datagram, and those can get lost on the way.
///
/// It opens once `listen` is set, even if nobody is there, because UDP has no connections. It receives
/// from anyone.
pub struct Udp {
    /// Who gets the bytes that arrive, as `StreamBytes`, and hears when the port opens or closes, as
    /// `StreamStatus`.
    pub to: NodeId,
}

/// A port that's open.
struct Connection {
    socket: UdpSocket,
    /// `None` if it only receives.
    device: Option<SocketAddrV4>,
    /// Receives until it's dropped.
    _reader: Source,
}

impl Component for Udp {
    type Event = UdpEvent;
    type Params = UdpParams;
    type Tlm = UdpTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut connection: Option<Connection> = None;
        let mut closed_at = Duration::ZERO;

        while let Some(event) = ctx.next().await {
            match event {
                UdpEvent::Read(data) => {
                    tlm!(ctx, received += data.len() as u64);
                    if ctx.params().print {
                        log!(ctx, HI, "{}", readable(&data));
                    }
                    send!(ctx, self.to, StreamBytes { data });
                }
                UdpEvent::Write(bytes) => write(&connection, &bytes.data, &mut ctx),
                // The next `Check` opens it again.
                UdpEvent::SettingsChanged
                | UdpEvent::Stopped
                | UdpEvent::Cmd(UdpCmd::Reopen) => {
                    if connection.take().is_some() {
                        send!(ctx, self.to, StreamStatus { open: false });
                    }
                    closed_at = ctx.now();
                    tlm!(ctx, status = "closed".to_string());
                }
                UdpEvent::Check => {
                    if connection.is_none() && ctx.now() - closed_at >= CLOSED {
                        connection = open(&mut ctx);
                        if connection.is_some() {
                            send!(ctx, self.to, StreamStatus { open: true });
                        }
                    }
                }
            }
        }
    }
}

/// `None` if `listen` isn't set or it can't be opened. Telemetry says which.
fn open(ctx: &mut Context<Udp>) -> Option<Connection> {
    let params = ctx.params();
    if params.listen == 0 {
        tlm!(ctx, status = "not connected".to_string());
        return None;
    }
    match bind(&params) {
        Ok((socket, device, input)) => {
            tlm!(ctx, status = format!("open, {}", params.listen));
            let _reader = ctx.source(reader(input), UdpEvent::Stopped);
            Some(Connection { socket, device, _reader })
        }
        Err(error) => {
            tlm!(ctx, status = format!("can't open {}: {error}", params.listen));
            None
        }
    }
}

/// The socket, where to send, and the socket again for receiving.
fn bind(params: &UdpParams) -> io::Result<(UdpSocket, Option<SocketAddrV4>, UdpSocket)> {
    let device = if params.ip.is_empty() {
        None
    } else {
        let ip: Ipv4Addr =
            params.ip.parse().map_err(|_| io::Error::other(format!("{} isn't an IP address", params.ip)))?;
        Some(SocketAddrV4::new(ip, params.port as u16))
    };
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, params.listen as u16))?;
    socket.set_read_timeout(Some(QUIET))?;
    socket.set_broadcast(true)?;
    let input = socket.try_clone()?;
    Ok((socket, device, input))
}

/// Waits for the next datagram each time it's called. `Interrupted` if none came for a while.
fn reader(socket: UdpSocket) -> impl FnMut() -> io::Result<UdpEvent> {
    let mut datagram = vec![0; LARGEST];
    move || match socket.recv(&mut datagram) {
        Ok(length) => Ok(UdpEvent::Read(datagram[..length].to_vec())),
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            Err(ErrorKind::Interrupted.into())
        }
        Err(error) => Err(error),
    }
}

fn write(connection: &Option<Connection>, data: &[u8], ctx: &mut Context<Udp>) {
    let size = data.len() as u64;
    // Not logged, because that could be a line for every message. `status` and `ip` already say it.
    let Some(Connection { socket, device: Some(device), .. }) = connection else {
        return tlm!(ctx, unsent += size);
    };
    match socket.send_to(data, device) {
        Ok(_) => tlm!(ctx, sent += size),
        Err(error) => {
            tlm!(ctx, unsent += size);
            log!(ctx, WARN, "Can't send: {error}");
        }
    }
}
