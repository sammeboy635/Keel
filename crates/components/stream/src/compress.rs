use crate::layer::{Layer, Received, Sizes};
use crate::packets::LONGEST;
use crate::tamp::Window;

/// What the first byte of a packet has if the rest isn't compressed. Its other bits are the packet's number.
const PLAIN: u8 = 0x80;

/// Makes packets smaller, with Tamp. Small ones too, because it refers back to what went through before: the
/// log and telemetry of a program get about 3 times smaller. Data that looks random stays as it is.
///
/// Put it before `Secure`, because encrypted bytes look random:
///
/// ```ignore
/// let layers: Vec<Box<dyn Layer>> = vec![Box::new(Compress::new()), Box::new(Secure::new(key))];
/// system.spawn("port", PORT, Tcp { to: LINK, layers });
/// ```
///
/// Every packet has to arrive, and in order. If one is missing, the connection ends and starts over.
///
/// How long a compressed packet is says a little about what's in it, even if it's encrypted. So don't use it
/// if someone else can choose some of what's sent, and must not find out the rest.
pub struct Compress {
    sent: Way,
    received: Way,
    sizes: Sizes,
}

/// What went one way.
struct Way {
    window: Window,
    /// The number of the next packet.
    next: u8,
}

impl Way {
    fn new() -> Self {
        Self { window: Window::new(), next: 0 }
    }

    /// The number of this packet.
    fn count(&mut self) -> u8 {
        let number = self.next;
        self.next = (number + 1) % PLAIN;
        number
    }
}

impl Compress {
    fn count(&mut self, before: usize, after: usize) {
        self.sizes.before += before as u64;
        self.sizes.after += after as u64;
    }

    pub fn new() -> Self {
        Self { sent: Way::new(), received: Way::new(), sizes: Sizes::default() }
    }
}

impl Default for Compress {
    fn default() -> Self {
        Self::new()
    }
}

impl Layer for Compress {
    fn opened(&mut self) -> Result<Option<Vec<u8>>, String> {
        *self = Self { sizes: self.sizes, ..Self::new() };
        Ok(None)
    }

    fn sizes(&self) -> Option<Sizes> {
        Some(self.sizes)
    }

    fn send(&mut self, packet: Vec<u8>) -> Result<Vec<u8>, String> {
        let number = self.sent.count();
        let compressed = self.sent.window.compress(&packet);
        let sent = if compressed.len() < packet.len() {
            [&[number], &compressed[..]].concat()
        } else {
            [&[number | PLAIN], &packet[..]].concat()
        };
        self.count(packet.len(), sent.len());
        Ok(sent)
    }

    fn receive(&mut self, compressed: Vec<u8>) -> Result<Received, String> {
        let (first, rest) = compressed.split_first().ok_or("an empty packet")?;
        if first & !PLAIN != self.received.count() {
            return Err("a packet is missing".to_string());
        }
        let window = &mut self.received.window;
        let packet = if first & PLAIN == 0 {
            window.decompress(rest, LONGEST).ok_or("can't decompress what the other side sent")?
        } else {
            window.add(rest);
            rest.to_vec()
        };
        self.count(packet.len(), compressed.len());
        Ok(Received { packet: Some(packet), answer: None })
    }
}
