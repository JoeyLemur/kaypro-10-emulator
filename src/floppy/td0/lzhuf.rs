//! TeleDisk 2.x advanced compression: a 4 KiB LZSS window and adaptive Huffman codes.

use std::io::{self, Read};

const WINDOW_SIZE: usize = 4096;
const MAX_MATCH: usize = 60;
const FIRST_MATCH: usize = 256;
const MIN_MATCH: usize = 3;
const SYMBOLS: usize = FIRST_MATCH + MAX_MATCH - MIN_MATCH + 1;
const NODES: usize = SYMBOLS * 2 - 1;
const ROOT: usize = NODES - 1;
const RESCALE_WEIGHT: u16 = 0x8000;

/// A streaming decoder. TeleDisk provides its own end-of-tracks marker.
pub(super) struct Decoder<R> {
    bits: Bits<R>,
    tree: Tree,
    window: [u8; WINDOW_SIZE],
    head: usize,
    copy_at: usize,
    copy_left: usize,
}

impl<R: Read> Decoder<R> {
    pub(super) fn new(source: R) -> Self {
        let head = WINDOW_SIZE - MAX_MATCH;
        let mut window = [0; WINDOW_SIZE];
        // The encoder seeds the history before the initial write cursor.
        window[..head].fill(b' ');
        Self {
            bits: Bits {
                source,
                buffer: 0,
                remaining: 0,
            },
            tree: Tree::new(),
            window,
            head,
            copy_at: 0,
            copy_left: 0,
        }
    }

    fn next_byte(&mut self) -> io::Result<u8> {
        let byte = if self.copy_left != 0 {
            self.copy_byte()
        } else {
            let symbol = self.tree.read_symbol(&mut self.bits)?;
            if symbol < FIRST_MATCH {
                symbol as u8
            } else {
                let distance = self.bits.match_distance()?;
                self.copy_at = self.head.wrapping_sub(distance) & (WINDOW_SIZE - 1);
                self.copy_left = symbol - FIRST_MATCH + MIN_MATCH;
                self.copy_byte()
            }
        };
        self.window[self.head] = byte;
        self.head = (self.head + 1) & (WINDOW_SIZE - 1);
        Ok(byte)
    }

    /// Walk the ring one byte at a time so an overlapping match can repeat itself.
    fn copy_byte(&mut self) -> u8 {
        let byte = self.window[self.copy_at];
        self.copy_at = (self.copy_at + 1) & (WINDOW_SIZE - 1);
        self.copy_left -= 1;
        byte
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        for (index, byte) in output.iter_mut().enumerate() {
            match self.next_byte() {
                Ok(value) => *byte = value,
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(index),
                Err(error) => return Err(error),
            }
        }
        Ok(output.len())
    }
}

struct Bits<R> {
    source: R,
    buffer: u8,
    remaining: u8,
}

impl<R: Read> Bits<R> {
    fn bit(&mut self) -> io::Result<usize> {
        if self.remaining == 0 {
            self.source
                .read_exact(std::slice::from_mut(&mut self.buffer))?;
            self.remaining = 8;
        }
        let bit = (self.buffer >> 7) as usize;
        self.buffer <<= 1;
        self.remaining -= 1;
        Ok(bit)
    }

    /// The upper six position bits have a fixed canonical prefix code.
    fn match_distance(&mut self) -> io::Result<usize> {
        let mut code = (self.bit()? << 1) | self.bit()?;
        let mut first_code = 0;
        let mut first_position = 0;
        for count in [1, 3, 8, 12, 24, 16] {
            code = (code << 1) | self.bit()?;
            if (first_code..first_code + count).contains(&code) {
                let mut position = first_position + code - first_code;
                for _ in 0..6 {
                    position = (position << 1) | self.bit()?;
                }
                return Ok(position + 1);
            }
            first_code = (first_code + count) * 2;
            first_position += count;
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid TeleDisk match position",
        ))
    }
}

/// Nodes are ordered by nondecreasing weight and siblings occupy adjacent slots.
/// Each node stores a child pair's first slot, or a symbol tagged with NODES.
struct Tree {
    weights: [u16; NODES],
    children: [usize; NODES],
    parent: [usize; NODES + SYMBOLS],
}

impl Tree {
    fn new() -> Self {
        let mut tree = Self {
            weights: [0; NODES],
            children: [0; NODES],
            parent: [0; NODES + SYMBOLS],
        };
        for symbol in 0..SYMBOLS {
            tree.weights[symbol] = 1;
            tree.children[symbol] = NODES + symbol;
            tree.attach_children(symbol);
        }
        for (node, first_child) in (SYMBOLS..NODES).zip((0..).step_by(2)) {
            tree.weights[node] = tree.weights[first_child] + tree.weights[first_child + 1];
            tree.children[node] = first_child;
            tree.attach_children(node);
        }
        tree
    }

    fn read_symbol(&mut self, bits: &mut Bits<impl Read>) -> io::Result<usize> {
        let mut child = self.children[ROOT];
        while child < NODES {
            child = self.children[child + bits.bit()?];
        }
        self.update(child);
        Ok(child - NODES)
    }

    /// Add weight along the leaf-to-root path, moving each changed node past
    /// lighter slots to preserve the sibling ordering for the next symbol.
    fn update(&mut self, leaf: usize) {
        if self.weights[ROOT] == RESCALE_WEIGHT {
            self.rescale();
        }
        let mut node = self.parent[leaf];
        loop {
            let weight = self.weights[node] + 1;
            self.weights[node] = weight;
            if node == ROOT {
                break;
            }
            let lighter = self.weights[node + 1..].partition_point(|&other| other < weight);
            if lighter != 0 {
                let target = node + lighter;
                self.weights.swap(node, target);
                self.children.swap(node, target);
                self.attach_children(node);
                self.attach_children(target);
                node = target;
            }
            node = self.parent[node];
        }
    }

    /// Halve leaf weights, then rebuild the internal nodes in stable order.
    fn rescale(&mut self) {
        let mut leaf = 0;
        for node in 0..NODES {
            if self.children[node] >= NODES {
                self.weights[leaf] = self.weights[node].div_ceil(2);
                self.children[leaf] = self.children[node];
                leaf += 1;
            }
        }
        for (end, first_child) in (SYMBOLS..NODES).zip((0..).step_by(2)) {
            let weight = self.weights[first_child] + self.weights[first_child + 1];
            let slot = self.weights[..end].partition_point(|&other| other <= weight);
            self.weights.copy_within(slot..end, slot + 1);
            self.children.copy_within(slot..end, slot + 1);
            self.weights[slot] = weight;
            self.children[slot] = first_child;
        }
        for node in 0..NODES {
            self.attach_children(node);
        }
    }

    fn attach_children(&mut self, node: usize) {
        let child = self.children[node];
        self.parent[child] = node;
        if child < NODES {
            self.parent[child + 1] = node;
        }
    }
}
