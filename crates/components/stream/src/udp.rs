use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;

use keel_core::prelude::*;

use crate::bytes::StreamBytes;
use crate::connection::{Connection, Device, StreamCmd, StreamTlm, QUIET};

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

events! {
    pub enum UdpEvent {
        Cmd(StreamCmd),
        SettingsChanged on UdpParams.{listen, ip, port},
        /// Someone sent this port bytes for its device.
        Write(StreamBytes),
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
    /// `StreamStatus`. Not `ALL_NODES`: every other port would pass the bytes on to its device.
    pub to: NodeId,
}

impl Component for Udp {
    type Event = UdpEvent;
    type Params = UdpParams;
    type Tlm = StreamTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut connection = Connection::new(self.to);

        while let Some(event) = ctx.next().await {
            let params = ctx.params();
            match event {
                UdpEvent::Read(data) => connection.received(&mut ctx, data, params.print),
                UdpEvent::Write(bytes) => connection.write(&mut ctx, &bytes.data),
                UdpEvent::SettingsChanged
                | UdpEvent::Stopped
                | UdpEvent::Cmd(StreamCmd::Reopen) => connection.close(&mut ctx),
                UdpEvent::Check => {
                    let name = match params.listen {
                        0 => String::new(),
                        port => port.to_string(),
                    };
                    connection.check(&mut ctx, &name, |ctx| {
                        let socket = Socket::open(&params)?;
                        let read = reader(socket.socket.clone());
                        Ok((socket, ctx.source(read, UdpEvent::Stopped)))
                    });
                }
            }
        }
    }
}

struct Socket {
    /// Shared with the reader, because an ESP32 can't make a second handle with `try_clone`.
    socket: Arc<UdpSocket>,
    /// `None` if it only receives.
    device: Option<SocketAddrV4>,
}

impl Socket {
    fn open(params: &UdpParams) -> io::Result<Self> {
        let device = if params.ip.is_empty() {
            None
        } else {
            let wrong = |_| io::Error::other(format!("{} isn't an IP address", params.ip));
            let ip: Ipv4Addr = params.ip.parse().map_err(wrong)?;
            Some(SocketAddrV4::new(ip, params.port as u16))
        };
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, params.listen as u16))?;
        socket.set_read_timeout(Some(QUIET))?;
        socket.set_broadcast(true)?;
        Ok(Self { socket: Arc::new(socket), device })
    }
}

impl Device for Socket {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let device = self.device.ok_or(ErrorKind::NotConnected)?;
        self.socket.send_to(data, device).map(|_| ())
    }
}

/// Waits for the next datagram each time it's called. `Interrupted` if none came for a while.
fn reader(socket: Arc<UdpSocket>) -> impl FnMut() -> io::Result<UdpEvent> {
    let mut datagram = vec![0; LARGEST];
    move || match socket.recv(&mut datagram) {
        Ok(length) => Ok(UdpEvent::Read(datagram[..length].to_vec())),
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            Err(ErrorKind::Interrupted.into())
        }
        Err(error) => Err(error),
    }
}
