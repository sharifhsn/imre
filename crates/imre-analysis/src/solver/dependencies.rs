//! Dependency IDs for SSA and returns are already dense. Only abstract
//! memory needs an associative map. The queue visits users in subscription
//! order and never observes the iteration order of a hash table.
use super::{Key, Task};
use crate::{Place, Statistics};
use imre_ir::{Body, Func};
use rustc_hash::FxHashMap;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Cell {
    pub users: Vec<Task>,
    pub expansions: [u8; 2],
    pub float_expansions: u8,
    pub diagnosed: bool,
}

#[derive(Default)]
struct BodyCells {
    values: Vec<Cell>,
    result: Cell,
}

pub(super) struct Dependencies {
    frames: Vec<BodyCells>,
    memory: FxHashMap<Place, Cell>,
    namespaces: FxHashMap<imre_ir::File, Cell>,
}

impl Dependencies {
    pub fn new(n: usize) -> Self {
        Self {
            frames: (0..n).map(|_| BodyCells::default()).collect(),
            memory: FxHashMap::default(),
            namespaces: FxHashMap::default(),
        }
    }

    pub fn enter(&mut self, f: Func, body: &Body) {
        self.frames[f.index()]
            .values
            .resize_with(body.values().len(), Cell::default);
    }

    pub fn cell(&mut self, key: Key) -> &mut Cell {
        match key {
            Key::Value(site) => &mut self.frames[site.function.index()].values[site.value.index()],
            Key::Return(f) => &mut self.frames[f.index()].result,
            Key::Memory(slot) => self.memory.entry(slot).or_default(),
            Key::PublicNames(file) => self.namespaces.entry(file).or_default(),
        }
    }
}

pub(super) struct Queue {
    pending: Vec<Vec<bool>>,
    tasks: VecDeque<Task>,
}
impl Queue {
    pub fn new(n: usize) -> Self {
        Self {
            pending: vec![Vec::new(); n],
            tasks: VecDeque::new(),
        }
    }

    pub fn enter(&mut self, f: Func, body: &Body) {
        self.pending[f.index()].resize(body.blocks().len(), false);
    }

    pub fn schedule(&mut self, key: Task, stats: &mut Statistics) {
        let pending = &mut self.pending[key.function.index()][key.block.index()];
        if !std::mem::replace(pending, true) {
            self.tasks.push_back(key);
            stats.peak_queue = stats.peak_queue.max(self.tasks.len());
        }
    }

    pub fn pop(&mut self) -> Option<Task> {
        let key = self.tasks.pop_front()?;
        self.pending[key.function.index()][key.block.index()] = false;
        Some(key)
    }
}
