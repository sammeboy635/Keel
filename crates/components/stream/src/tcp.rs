use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use keel_core::prelude::*;

use crate::bytes::StreamBytes;
use crate::connection::{Connection, Device, StreamCmd, StreamTlm, QUIET};
use crate::layer::{Layer, Layers};

/// The most bytes to read at once.
const LARGEST_READ: usize = 4096;
/// How long to wait for the other side to answer, or to take what's sent.
const PATIENCE: Duration = Duration::from_secs(2);
/// Between attempts to connect, also after a connection is lost.
const PAUSE: Duration = Duration::from_secs(1);

params! {
    pub struct TcpParams {
        address: String = String::new() => "What it connects to, such as 192.168.1.20:5000 (empty = it waits on `listen`)",
        listen: u32 = 0, 0..=65_535 => "Port that it waits on for a connection, if `address` is empty (0 = not connected)",
        silence_s: u32 = 0, 0..=3_600 => "Connect again if nothing arrives for this many seconds (0 = never)",
        packets: bool = false => "Keep each `StreamBytes` whole, for a port between two keel programs (the same on both sides)",
        print: bool = false => "Log everything that arrives, for testing",
    }
}

events! {
    pub enum TcpEvent {
        Cmd(StreamCmd),
        SettingsChanged on TcpParams.{address, listen, silence_s},
        /// Someone sent this port bytes for the other side.
        Write(StreamBytes),
        Opened(Peer),
        /// The other side sent these bytes.
        Read(Vec<u8>),
        /// There's no connection, and why.
        Closed(String),
        /// Never happens, because the thread that reads keeps trying.
        Stopped,
        /// For the layers.
        Tick every 1 s,
    }
}

/// A TCP connection, to a device or another program. It connects to `address`, or waits on `listen` for the
/// other side to connect. If the connection is lost, it tries again.
///
/// Nothing gets lost or out of order while it's open, but TCP doesn't keep each `StreamBytes` whole: two can
/// arrive as one, or one in parts. Turn on `packets` if a program that does the same is on the other side, as
/// a `Link` needs.
///
/// One connection at a time: another one waits until the first is gone. If the other side loses power, it
/// can't say so. Set `silence_s` to notice, if it normally sends all the time.
///
/// Without a layer for it, nothing is encrypted, and it takes a connection from anyone.
pub struct Tcp {
    /// Who gets the bytes that arrive, as `StreamBytes`, and hears when the port opens or closes, as
    /// `StreamStatus`. Not `ALL_NODES`: every other port would pass the bytes on to its device.
    pub to: NodeId,
    /// What changes each packet on its way, such as `Secure`. They're used in this order to send, so the one
    /// that encrypts comes last. The other side needs the same. None for a device. Any layer also turns on
    /// `packets`.
    pub layers: Vec<Box<dyn Layer>>,
}

impl Component for Tcp {
    type Event = TcpEvent;
    type Params = TcpParams;
    type Tlm = StreamTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut connection = Connection::with_layers(self.to, Layers::new(self.layers));
        start(&mut connection, &mut ctx);

        while let Some(event) = ctx.next().await {
            let params = ctx.params();
            connection.packets = params.packets;
            match event {
                TcpEvent::Opened(peer) => {
                    let name = peer.address.to_string();
                    connection.opened(&mut ctx, &name, peer);
                }
                TcpEvent::Read(data) => connection.received(&mut ctx, data, params.print),
                TcpEvent::Write(bytes) => connection.write(&mut ctx, bytes.data),
                TcpEvent::Closed(why) => connection.lost(&mut ctx, why),
                TcpEvent::SettingsChanged | TcpEvent::Cmd(StreamCmd::Reopen) => {
                    connection.close(&mut ctx);
                    start(&mut connection, &mut ctx);
                }
                TcpEvent::Tick => connection.tick(&mut ctx),
                TcpEvent::Stopped => {}
            }
        }
    }
}

/// Starts to connect, or to wait for a connection, unless neither is set.
fn start(connection: &mut Connection<Peer>, ctx: &mut Context<Tcp>) {
    let params = ctx.params();
    let side = if !params.address.is_empty() {
        Side::Connect { address: params.address }
    } else if params.listen != 0 {
        Side::Listen { port: params.listen as u16, listener: None }
    } else {
        return tlm!(ctx, status = "not connected".to_string());
    };
    let silence = match params.silence_s {
        0 => None,
        seconds => Some(Duration::from_secs(seconds.into())),
    };
    let mut reader = Reader { side, silence, open: None, buffer: vec![0; LARGEST_READ] };
    connection.read_from(ctx.source(move || reader.next(), TcpEvent::Stopped));
}

/// The other side of an open connection, for writing to.
pub struct Peer {
    /// Shared with the reader, because an ESP32 can't make a second handle with `try_clone`.
    stream: Arc<TcpStream>,
    address: SocketAddr,
}

/// Ends the connection. The reader notices.
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Device for Peer {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let mut stream = &*self.stream;
        stream.write_all(data).inspect_err(|_| {
            // Maybe a part was sent, so what comes next would make no sense. The reader notices, and says
            // that it's closed.
            let _ = self.stream.shutdown(Shutdown::Both);
        })
    }
}

enum Side {
    Connect {
        address: String,
    },
    Listen {
        port: u16,
        /// Once it listens.
        listener: Option<TcpListener>,
    },
}

/// Connects, and then reads, on a thread of its own because both can take long.
struct Reader {
    side: Side,
    /// How long nothing may arrive, if that matters.
    silence: Option<Duration>,
    /// While it's connected, and when something last arrived.
    open: Option<(Arc<TcpStream>, Instant)>,
    buffer: Vec<u8>,
}

impl Reader {
    /// Waits for the next thing to happen. `Interrupted` if nothing did for a while, and no other errors.
    fn next(&mut self) -> io::Result<TcpEvent> {
        let result = if self.open.is_some() { self.read() } else { self.open() };
        match result {
            Err(error) if error.kind() != ErrorKind::Interrupted => {
                self.open = None;
                thread::sleep(PAUSE);
                Ok(TcpEvent::Closed(error.to_string()))
            }
            result => result,
        }
    }

    fn open(&mut self) -> io::Result<TcpEvent> {
        let stream = match &mut self.side {
            Side::Connect { address } => connect(address)?,
            Side::Listen { listener: Some(listener), .. } => accept(listener)?,
            Side::Listen { port, listener } => {
                *listener = Some(listen(*port)?);
                return Ok(TcpEvent::Closed(format!("waiting for a connection on port {port}")));
            }
        };
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(QUIET))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        let address = stream.peer_addr()?;
        let stream = Arc::new(stream);
        self.open = Some((stream.clone(), Instant::now()));
        Ok(TcpEvent::Opened(Peer { stream, address }))
    }

    fn read(&mut self) -> io::Result<TcpEvent> {
        let (stream, last) = self.open.as_mut().ok_or(ErrorKind::NotConnected)?;
        match (&**stream).read(&mut self.buffer) {
            Ok(0) => Err(io::Error::other("the other side hung up")),
            Ok(length) => {
                *last = Instant::now();
                Ok(TcpEvent::Read(self.buffer[..length].to_vec()))
            }
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if self.silence.is_some_and(|silence| last.elapsed() >= silence) {
                    return Err(io::Error::other("nothing arrived for too long"));
                }
                Err(ErrorKind::Interrupted.into())
            }
            Err(error) => Err(error),
        }
    }
}

/// Tries each address that the name has.
fn connect(address: &str) -> io::Result<TcpStream> {
    let connect = || {
        let mut result = Err(ErrorKind::NotFound.into());
        for found in address.to_socket_addrs()? {
            result = TcpStream::connect_timeout(&found, PATIENCE);
            if result.is_ok() {
                break;
            }
        }
        result
    };
    connect().map_err(|error| io::Error::other(format!("can't reach {address}: {error}")))
}

fn listen(port: u16) -> io::Result<TcpListener> {
    let listen = || {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))?;
        // Otherwise the thread would wait for a connection even after the port is closed.
        listener.set_nonblocking(true)?;
        Ok(listener)
    };
    listen().map_err(|error: io::Error| io::Error::other(format!("can't listen on port {port}: {error}")))
}

/// `Interrupted` if nobody connected for a while.
fn accept(listener: &TcpListener) -> io::Result<TcpStream> {
    match listener.accept() {
        Ok((stream, _)) => {
            // On some systems it starts out like its listener.
            stream.set_nonblocking(false)?;
            Ok(stream)
        }
        Err(error) if error.kind() == ErrorKind::WouldBlock => {
            thread::sleep(QUIET);
            Err(ErrorKind::Interrupted.into())
        }
        Err(error) => Err(error),
    }
}
