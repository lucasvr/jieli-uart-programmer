//! Copies the chip's console output on PB9 to stdout.

use crate::line::Line;
use eyre::Result;
use std::io::Write as _;
use std::time::{Duration, Instant};

pub struct Console {
    line: Box<dyn Line>,
}

impl Console {
    pub fn new(line: Box<dyn Line>) -> Self {
        Self { line }
    }

    /// Runs `restart`, then copies the chip's output for `secs`, or until
    /// interrupted.
    pub fn run(
        mut self,
        baud: u32,
        secs: Option<f64>,
        restart: impl FnOnce(&mut dyn Line) -> Result<()>,
    ) -> Result<()> {
        self.line.console_mode(baud)?;
        restart(&mut *self.line)?;
        let start = Instant::now();
        let mut out = std::io::stdout().lock();
        while secs.is_none_or(|s| start.elapsed().as_secs_f64() < s) {
            let data = self.line.read(1024, Duration::from_millis(60))?;
            if !data.is_empty() {
                out.write_all(&data)?;
                out.flush()?;
            }
        }
        Ok(())
    }
}
