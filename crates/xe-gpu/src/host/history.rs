//! What pipelines games have used, for the next run to build ahead of time.
//!
//! A file of JSON lines that only grows. Lines from another version that
//! cannot be read are dropped, with all after them.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use super::pipeline::Key;
use crate::shader::Kind;

/// Shaders are numbered in the order they come in the file.
#[derive(Serialize, Deserialize)]
pub enum Line {
    Vertex(Vec<u32>),
    Pixel(Vec<u32>),
    Pipeline(Key),
}

pub struct History {
    file: File,
    /// The number of each program in the file, and how many there are.
    numbers: FxHashMap<usize, u32>,
    shaders: u32,
}

impl History {
    /// None if another emulator is using it.
    pub fn open(dir: &Path) -> io::Result<Option<(History, Vec<Line>)>> {
        std::fs::create_dir_all(dir)?;
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("pipelines"))?;
        if file.try_lock().is_err() {
            return Ok(None);
        }
        let mut old = Vec::new();
        file.read_to_end(&mut old)?;
        let mut good = 0;
        let mut lines = Vec::new();
        for l in old.split_inclusive(|&b| b == b'\n').take_while(|l| l.ends_with(b"\n")) {
            let Ok(line) = serde_json::from_slice(l) else { break };
            lines.push(line);
            good += l.len() as u64;
        }
        file.set_len(good)?;
        file.seek(SeekFrom::End(0))?;
        Ok(Some((History { file, numbers: Default::default(), shaders: 0 }, lines)))
    }

    /// The next shader in the file is `program`.
    pub fn number(&mut self, program: usize) {
        self.numbers.insert(program, self.shaders);
        self.shaders += 1;
    }

    /// Note a pipeline down, with the words of its shaders if they are new.
    pub fn add(&mut self, mut key: Key, words: [&[u32]; 2]) -> io::Result<()> {
        let mut text = Vec::new();
        let pixel = key.pixels.as_mut().map(|p| (&mut p.id, Kind::Pixel, words[1]));
        for (id, kind, words) in std::iter::once((&mut key.vertex, Kind::Vertex, words[0])).chain(pixel) {
            let program = *id as usize;
            if !self.numbers.contains_key(&program) {
                let words = words.to_vec();
                serde_json::to_writer(&mut text, &if kind == Kind::Vertex { Line::Vertex(words) } else { Line::Pixel(words) })?;
                text.push(b'\n');
                self.number(program);
            }
            *id = self.numbers[&program];
        }
        serde_json::to_writer(&mut text, &Line::Pipeline(key))?;
        text.push(b'\n');
        self.file.write_all(&text)
    }
}
