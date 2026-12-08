use super::wire::{self, Code, MAX_CHUNK};
use std::{
    collections::{BTreeMap, VecDeque},
    ops::Bound::{Excluded, Unbounded},
    time::Duration,
};
use tokio::time::Instant;

pub(super) const MAX_CHANNELS: usize = 8;
const MAX_QUEUED_FRAMES: usize = 64;
const MAX_QUEUED_BYTES: usize = 512 * 1024;
pub(super) const WINDOW: u32 = 256 * 1024;
const CREDIT_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Channel {
    rx_credit: u32,
    rx_sequence: u64,
    tx_credit: u32,
    tx_sequence: u64,
    queued: VecDeque<Box<[u8]>>,
    bytes: usize,
    stall: Option<Instant>,
}

impl Channel {
    fn writable(&self) -> bool {
        self.queued
            .front()
            .is_some_and(|chunk| chunk.len() <= self.tx_credit as usize)
    }

    fn update_stall(&mut self) {
        if self.queued.is_empty() || self.writable() {
            self.stall = None;
        } else {
            self.stall
                .get_or_insert_with(|| Instant::now() + CREDIT_DEADLINE);
        }
    }
}

/// Connection-local state. Only a trusted, authorized desktop dispatcher can
/// provision a channel or queue application output; N2 has no such dispatcher.
#[derive(Default)]
pub(super) struct Channels {
    open: BTreeMap<u32, Channel>,
    // Bounded by the connection's request-ID limit. Retain just the credit and
    // sequence state needed to validate frames already in flight at desktop close.
    desktop_closed: BTreeMap<u32, Channel>,
    last_id: u32,
    last_sent: u32,
    bytes: usize,
}

impl Channels {
    pub(super) fn open(&mut self) -> Result<u32, Code> {
        if self.open.len() == MAX_CHANNELS {
            return Err(Code::Backpressure);
        }
        let id = self.last_id.checked_add(1).ok_or(Code::Backpressure)?;
        self.open.insert(id, Channel::default());
        self.last_id = id;
        Ok(id)
    }

    pub(super) fn provisioned(&self) -> bool {
        self.last_id != 0
    }

    pub(super) fn contains(&self, id: u32) -> bool {
        self.open.contains_key(&id)
    }

    pub(super) fn desktop_closed(&self, id: u32) -> bool {
        self.desktop_closed.contains_key(&id)
    }

    fn receiving(&mut self, id: u32) -> Result<&mut Channel, Code> {
        self.open
            .get_mut(&id)
            .or_else(|| self.desktop_closed.get_mut(&id))
            .ok_or(Code::ProtocolError)
    }

    pub(super) fn queue(&mut self, id: u32, bytes: Vec<u8>) -> Result<(), Code> {
        let channel = self.open.get_mut(&id).ok_or(Code::ProtocolError)?;
        let len = bytes.len();
        if !(1..=MAX_CHUNK).contains(&len)
            || channel.bytes + len > WINDOW as usize
            || self.bytes + len > MAX_QUEUED_BYTES
            || channel.queued.len() == MAX_QUEUED_FRAMES
        {
            return Err(Code::Backpressure);
        }
        channel.queued.push_back(bytes.into_boxed_slice());
        channel.bytes += len;
        self.bytes += len;
        channel.update_stall();
        Ok(())
    }

    fn add_credit(window: &mut u32, bytes: u32) -> Result<(), Code> {
        *window = window
            .checked_add(bytes)
            .filter(|&sum| bytes > 0 && sum <= WINDOW)
            .ok_or(Code::ProtocolError)?;
        Ok(())
    }

    pub(super) fn credit(&mut self, id: u32, bytes: u32) -> Result<(), Code> {
        let channel = self.receiving(id)?;
        Self::add_credit(&mut channel.tx_credit, bytes)?;
        channel.update_stall();
        Ok(())
    }

    pub(super) fn grant(&mut self, id: u32, bytes: u32) -> Result<(), Code> {
        Self::add_credit(&mut self.receiving(id)?.rx_credit, bytes)
    }

    pub(super) fn accept(&mut self, id: u32, seq: u64, len: u32) -> Result<(), Code> {
        let channel = self.receiving(id)?;
        if channel.rx_sequence.checked_add(1) != Some(seq) || len > channel.rx_credit {
            return Err(Code::ProtocolError);
        }
        channel.rx_sequence = seq;
        channel.rx_credit -= len;
        Ok(())
    }

    pub(super) fn next(&mut self) -> Result<Option<(u32, Vec<u8>)>, Code> {
        let next = self
            .open
            .range((Excluded(self.last_sent), Unbounded))
            .chain(self.open.range(..=self.last_sent))
            .find_map(|(&id, channel)| channel.writable().then_some(id));
        let Some(id) = next else { return Ok(None) };
        let channel = self.open.get_mut(&id).expect("selected open channel");
        let sequence = channel
            .tx_sequence
            .checked_add(1)
            .ok_or(Code::ProtocolError)?;
        let chunk = channel.queued.pop_front().expect("selected nonempty queue");
        channel.tx_sequence = sequence;
        channel.tx_credit -= chunk.len() as u32;
        channel.bytes -= chunk.len();
        self.bytes -= chunk.len();
        self.last_sent = id;
        channel.update_stall();
        Ok(Some((id, wire::data(id, sequence, &chunk))))
    }

    fn remove(&mut self, id: u32) -> Result<Channel, Code> {
        let channel = self.open.remove(&id).ok_or(Code::ProtocolError)?;
        self.bytes -= channel.bytes;
        Ok(channel)
    }

    pub(super) fn close(&mut self, id: u32) -> Result<(), Code> {
        self.remove(id).map(drop)
    }

    pub(super) fn desktop_close(&mut self, id: u32) -> Result<(), Code> {
        let Channel {
            rx_credit,
            rx_sequence,
            tx_credit,
            ..
        } = self.remove(id)?;
        self.desktop_closed.insert(
            id,
            Channel {
                rx_credit,
                rx_sequence,
                tx_credit,
                ..Channel::default()
            },
        );
        Ok(())
    }

    pub(super) fn drained(&self, id: u32) -> bool {
        self.open.get(&id).is_some_and(|c| c.queued.is_empty())
    }

    pub(super) fn next_stall(&self) -> Option<(Instant, u32)> {
        self.open
            .iter()
            .filter_map(|(&id, channel)| Some((channel.stall?, id)))
            .min()
    }
}
