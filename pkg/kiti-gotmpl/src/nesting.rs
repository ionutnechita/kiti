// SPDX-License-Identifier: Apache-2.0
//! One limit for everything that recurses while a template runs: nested
//! blocks, pipelines and templates, and functions that descend into a value.
//!
//! A chart chooses how deep these go: a value can be as deep as a loop makes
//! it, or contain itself. Running out of stack ends the process, so the
//! depth is counted per thread (values never leave theirs). Code that cannot
//! return an error stops descending, and the evaluation that called it
//! fails: see [`exceeded`].

use std::cell::Cell;

/// Levels of blocks, pipelines and values that may be open at once. Charts
/// stay below a hundred; values read from YAML or JSON have at most 1000.
pub const MAX_NESTING: usize = 4000;

/// Stack that [`MAX_NESTING`] levels fit in, with a wide margin, also in a
/// debug build. Run templates nobody vouches for on a thread that has it.
pub const STACK_SIZE: usize = 256 << 20;

pub(crate) const MESSAGE: &str =
    "values or blocks are nested too deeply, or a value contains itself";

thread_local! {
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    static EXCEEDED: Cell<bool> = const { Cell::new(false) };
}

/// An open level, closed when dropped.
#[derive(Debug)]
pub struct Level(());

impl Drop for Level {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get() - 1);
    }
}

/// Open a level; `None` past the limit, and from then on until the
/// evaluation failed: a value that contains itself twice would otherwise be
/// descended into again and again.
pub fn enter() -> Option<Level> {
    if EXCEEDED.get() {
        return None;
    }
    if DEPTH.get() >= MAX_NESTING {
        EXCEEDED.set(true);
        return None;
    }
    DEPTH.set(DEPTH.get() + 1);
    Some(Level(()))
}

/// Whether the limit was passed since the last call.
pub(crate) fn exceeded() -> bool {
    EXCEEDED.replace(false)
}
