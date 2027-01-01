/// Something that changes each packet on its way through a port, such as by encrypting it. Both sides of the
/// port need the same layers, in the same order. Together, they can add up to 1,024 bytes to a packet.
///
/// An error from any of these ends the connection, and is what the port's status then says.
pub trait Layer: Send {
    /// The port has just opened, maybe again: start over. Returns what to send to the other side's layer
    /// first, if anything.
    fn opened(&mut self) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    /// Whether packets can go through. If not, the layer waits for something from the other side's.
    fn is_ready(&self) -> bool {
        true
    }

    /// Changes a packet on its way out.
    fn send(&mut self, packet: Vec<u8>) -> Result<Vec<u8>, String>;

    /// Takes what the other side's layer sent, and changes it back.
    fn receive(&mut self, packet: Vec<u8>) -> Result<Received, String>;

    /// Called once a second while the port is open. Returns what to send to the other side's layer, if
    /// anything.
    fn tick(&mut self) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    /// For a layer that compresses: how much, since the program started.
    fn sizes(&self) -> Option<Sizes> {
        None
    }
}

/// How many bytes went through a layer that compresses, both ways together.
#[derive(Clone, Copy, Default)]
pub struct Sizes {
    /// Before compressing, or after decompressing.
    pub before: u64,
    /// What they were on the way.
    pub after: u64,
}

/// What a `Layer` makes of something that arrived.
#[derive(Default)]
pub struct Received {
    /// The packet that the other side sent. `None` if it was only meant for the layer.
    pub packet: Option<Vec<u8>>,
    /// What to send back to the other side's layer.
    pub answer: Option<Vec<u8>>,
}

/// All layers of a port. The last is the closest to the device.
pub struct Layers {
    layers: Vec<Box<dyn Layer>>,
    /// The layers from here on have opened. Each opens once those after it are ready.
    opened: usize,
}

impl Layers {
    pub fn new(layers: Vec<Box<dyn Layer>>) -> Self {
        Self { opened: layers.len(), layers }
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    pub fn are_ready(&self) -> bool {
        self.opened == 0 && self.layers.first().is_none_or(|layer| layer.is_ready())
    }

    /// The port has just opened. Adds what to send to `out`, as the other methods do.
    pub fn start(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        self.opened = self.layers.len();
        self.open_next(out)
    }

    /// Changes a packet on its way out.
    pub fn send(&mut self, packet: Vec<u8>) -> Result<Vec<u8>, String> {
        self.send_from(0, packet)
    }

    /// Changes a packet that arrived back to what the other side sent, unless it was only for a layer.
    pub fn receive(
        &mut self,
        mut packet: Vec<u8>,
        out: &mut Vec<Vec<u8>>,
    ) -> Result<Option<Vec<u8>>, String> {
        for index in (0..self.layers.len()).rev() {
            let received = self.layers[index].receive(packet)?;
            if let Some(answer) = received.answer {
                out.push(self.send_from(index + 1, answer)?);
            }
            // Before the packet goes on, because the next layer has to be open for it.
            self.open_next(out)?;
            match received.packet {
                Some(next) => packet = next,
                None => return Ok(None),
            }
        }
        Ok(Some(packet))
    }

    pub fn tick(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        for index in self.opened..self.layers.len() {
            if let Some(packet) = self.layers[index].tick()? {
                out.push(self.send_from(index + 1, packet)?);
            }
        }
        Ok(())
    }

    /// Those of the layer that compresses, if there is one.
    pub fn sizes(&self) -> Option<Sizes> {
        self.layers.iter().find_map(|layer| layer.sizes())
    }

    /// Opens each layer that only waited for those after it.
    fn open_next(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        while self.opened > 0 && self.layers.get(self.opened).is_none_or(|layer| layer.is_ready()) {
            self.opened -= 1;
            if let Some(packet) = self.layers[self.opened].opened()? {
                out.push(self.send_from(self.opened + 1, packet)?);
            }
        }
        Ok(())
    }

    /// Takes a packet through the layers from `first` on.
    fn send_from(&mut self, first: usize, packet: Vec<u8>) -> Result<Vec<u8>, String> {
        self.layers[first..].iter_mut().try_fold(packet, |packet, layer| layer.send(packet))
    }
}
