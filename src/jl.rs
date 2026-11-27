//! JieLi's Forced Upgrade Tool 4.0 ("JL USB Updater"), with DIP switch 7 on.
//!
//! Its vendor interface (1544:464b, interface 0) is a serial port: request
//! 0xa1 opens it, requests 0x9a and 0x9b set the low and high halves of the
//! baud rate, and bulk endpoints 0x02 and 0x82 carry the line data. The
//! firmware treats a few baud rates as modes: 113 selects the single-wire
//! line on TX, and the next rate of 9600 baud or less power-cycles the target
//! and sends the UART key. The updater NAKs writes until the ROM acks the key.
//! 112 selects the single-wire line without the key.
//!
//! On Windows, JieLi's driver is bound to the interface and exposes it as a
//! virtual COM port, which takes the same baud rates.

use crate::boot::BootParams;
use crate::line::{Line, hex};
use eyre::{Result, WrapErr, bail, eyre};
use std::time::{Duration, Instant};

/// Sent by the ROM after the header and after the image.
const ROM_ACK: [u8; 5] = [0x55, 0xaa, 0x01, 0x20, 0x22];
/// Baud rate that selects single-wire mode with the UART key.
const KEY_MODE: u32 = 113;
/// Baud rate that selects single-wire mode without the key.
const SINGLE_WIRE: u32 = 112;

pub struct Updater {
    port: Port,
    baud: u32,
    verbose: bool,
}

impl Updater {
    pub const VID: u16 = 0x1544;
    pub const PID: u16 = 0x464b;

    /// Opens the updater over USB, or through the COM port `path`.
    pub fn open(path: Option<&str>, verbose: bool) -> Result<Self> {
        let port = match path {
            Some(p) => Port::Com(Com::open(p)?),
            None => Port::Usb(Usb::open()?),
        };
        Ok(Self {
            port,
            baud: 0,
            verbose,
        })
    }

    /// Whether an updater is plugged in.
    pub fn present() -> bool {
        use nusb::MaybeFuture;
        nusb::list_devices()
            .wait()
            .is_ok_and(|mut d| d.any(|d| d.vendor_id() == Self::VID && d.product_id() == Self::PID))
    }

    /// Runs the ROM stage: power-cycles the chip, sends the key, the header
    /// and the loader image. Returns whether the ROM acked the image.
    pub fn boot(&mut self, p: &BootParams, header: &[u8], image: &[u8]) -> Result<bool> {
        self.flush()?;
        self.set_baud(KEY_MODE)?;
        std::thread::sleep(Duration::from_millis(300));
        self.set_baud(p.rom_baud)?;
        // Held back by the updater until the ROM acks the key.
        if !self.send(header, Duration::from_secs(10))? {
            if self.verbose {
                eprintln!("[jl] the ROM did not ack the key");
            }
            return Ok(false);
        }
        if !self.expect_ack("header", header.len())? {
            return Ok(false);
        }
        self.set_baud(p.loader_baud)?;
        self.write(image)?;
        if !self.expect_ack("image", image.len())? {
            return Ok(false);
        }
        // Give the loader time to start.
        std::thread::sleep(Duration::from_millis(200));
        Ok(true)
    }

    /// Reads for 400 ms plus the time to send `sent` bytes, and returns
    /// whether the ROM's ack arrived. The ROM may repeat the ack, so the read
    /// does not stop at the first.
    fn expect_ack(&mut self, what: &str, sent: usize) -> Result<bool> {
        let deadline = Instant::now() + Duration::from_millis(400) + self.line_time(sent);
        let mut got = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left < Duration::from_millis(1) {
                break;
            }
            got.extend(self.read(64, left)?);
        }
        let ok = got.windows(ROM_ACK.len()).any(|w| w == ROM_ACK);
        if !ok && self.verbose {
            eprintln!("[jl] no ROM ack after the {what}: {}", hex(&got));
        }
        Ok(ok)
    }

    /// Time to send `len` bytes at the current baud rate.
    fn line_time(&self, len: usize) -> Duration {
        Duration::from_millis(len as u64 * 10_000 / u64::from(self.baud.max(1)))
    }

    /// Writes `data`. Returns false if it was not all sent within `timeout`.
    fn send(&mut self, data: &[u8], timeout: Duration) -> Result<bool> {
        if self.verbose {
            eprintln!("[tx {:4}] {}", data.len(), hex(data));
        }
        self.port.write(data, timeout)
    }
}

impl Line for Updater {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        let timeout = self.line_time(data.len()) + Duration::from_secs(2);
        if !self.send(data, timeout)? {
            bail!("timeout writing to the JL updater");
        }
        Ok(())
    }

    fn read(&mut self, max: usize, timeout: Duration) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; max];
        let n = self.port.read(&mut buf, timeout)?;
        buf.truncate(n);
        if self.verbose && n > 0 {
            eprintln!("[rx {n:4}] {}", hex(&buf));
        }
        Ok(buf)
    }

    fn flush(&mut self) -> Result<()> {
        let mut buf = [0u8; 256];
        while self.port.read(&mut buf, Duration::from_millis(1))? > 0 {}
        Ok(())
    }

    fn set_baud(&mut self, baud: u32) -> Result<()> {
        self.port.set_baud(baud)?;
        self.baud = baud;
        Ok(())
    }

    fn console_mode(&mut self, baud: u32) -> Result<()> {
        self.set_baud(SINGLE_WIRE)?;
        self.set_baud(baud)
    }
}

/// Raw access to the updater's serial channel.
enum Port {
    Usb(Usb),
    Com(Com),
}

impl Port {
    fn set_baud(&mut self, baud: u32) -> Result<()> {
        match self {
            Port::Usb(p) => p.set_baud(baud),
            Port::Com(p) => p.set_baud(baud),
        }
    }

    /// Returns false if `data` was not all sent within `timeout`.
    fn write(&mut self, data: &[u8], timeout: Duration) -> Result<bool> {
        match self {
            Port::Usb(p) => p.write(data, timeout),
            Port::Com(p) => p.write(data, timeout),
        }
    }

    /// Reads at least one byte, or returns 0 after `timeout`.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        match self {
            Port::Usb(p) => p.read(buf, timeout),
            Port::Com(p) => p.read(buf, timeout),
        }
    }
}

/// The vendor interface, over nusb.
struct Usb {
    iface: nusb::Interface,
    tx: nusb::Endpoint<nusb::transfer::Bulk, nusb::transfer::Out>,
    rx: nusb::Endpoint<nusb::transfer::Bulk, nusb::transfer::In>,
    /// Received bytes not yet returned.
    pending: Vec<u8>,
}

impl Usb {
    const IFACE: u8 = 0;
    const IN_QUEUE: usize = 4;
    const EP_OUT: u8 = 0x02;
    const EP_IN: u8 = 0x82;
    const REQ_OPEN: u8 = 0xa1;
    const REQ_BAUD_LO: u8 = 0x9a;
    const REQ_BAUD_HI: u8 = 0x9b;
    /// The request that power-cycles the target takes about 560 ms.
    const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);

    fn open() -> Result<Self> {
        use nusb::MaybeFuture;
        let dev = Self::find()?
            .open()
            .wait()
            .wrap_err("opening the JL updater")?;
        // Restarting the updater keeps the target unpowered long enough to
        // reset it. The updater's own power cycle often does not.
        let dev = if dev.reset().wait().is_ok() {
            drop(dev);
            Self::reopen()?
        } else {
            dev
        };
        let iface = dev
            .detach_and_claim_interface(Self::IFACE)
            .wait()
            .wrap_err(if cfg!(windows) {
                "claiming the JL updater's serial interface; pass its COM port with --jl-port"
            } else {
                "claiming the JL updater's serial interface"
            })?;
        let tx = iface.endpoint(Self::EP_OUT)?;
        let mut rx: nusb::Endpoint<nusb::transfer::Bulk, nusb::transfer::In> =
            iface.endpoint(Self::EP_IN)?;
        // Keep reads queued, as JieLi's Windows driver does.
        for _ in 0..Self::IN_QUEUE {
            rx.submit(rx.allocate(rx.max_packet_size() * 8));
        }
        let mut usb = Self {
            iface,
            tx,
            rx,
            pending: Vec::new(),
        };
        // What JieLi's Windows driver sends when the updater enumerates.
        usb.control(Self::REQ_OPEN, 0)?;
        usb.set_baud(115_200)?;
        usb.control(Self::REQ_OPEN, 1)?;
        Ok(usb)
    }

    fn find() -> Result<nusb::DeviceInfo> {
        use nusb::MaybeFuture;
        nusb::list_devices()
            .wait()?
            .find(|d| d.vendor_id() == Updater::VID && d.product_id() == Updater::PID)
            .ok_or_else(|| {
                eyre!(
                    "no JL updater found (USB {:04x}:{:04x}); is DIP switch 7 on?",
                    Updater::VID,
                    Updater::PID
                )
            })
    }

    /// Opens the updater once it has enumerated again after a reset.
    fn reopen() -> Result<nusb::Device> {
        use nusb::MaybeFuture;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let r = Self::find().and_then(|d| Ok(d.open().wait()?));
            match r {
                Ok(dev) => return Ok(dev),
                Err(e) if Instant::now() > deadline => {
                    return Err(e).wrap_err("reopening the JL updater after a reset");
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    fn control(&self, request: u8, value: u16) -> Result<()> {
        use nusb::MaybeFuture;
        use nusb::transfer::{ControlOut, ControlType, Recipient};
        self.iface
            .control_out(
                ControlOut {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Interface,
                    request,
                    value,
                    index: u16::from(Self::IFACE),
                    data: &[],
                },
                Self::CONTROL_TIMEOUT,
            )
            .wait()
            .wrap_err_with(|| format!("JL updater request {request:#04x}"))
    }

    fn set_baud(&mut self, baud: u32) -> Result<()> {
        self.control(Self::REQ_BAUD_LO, baud as u16)?;
        self.control(Self::REQ_BAUD_HI, (baud >> 16) as u16)
    }

    fn write(&mut self, data: &[u8], timeout: Duration) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        for chunk in data.chunks(4096) {
            let left = deadline.saturating_duration_since(Instant::now());
            let c = self
                .tx
                .transfer_blocking(chunk.to_vec().into(), left.max(Duration::from_millis(1)));
            match c.status {
                Ok(()) => {}
                Err(nusb::transfer::TransferError::Cancelled) => return Ok(false),
                Err(e) => return Err(e).wrap_err("writing to the JL updater"),
            }
        }
        Ok(true)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        if self.pending.is_empty()
            && let Some(c) = self.rx.wait_next_complete(timeout)
        {
            self.pending.extend_from_slice(&c.buffer);
            let mut b = c.buffer;
            b.clear();
            b.set_requested_len(self.rx.max_packet_size() * 8);
            self.rx.submit(b);
            c.status.wrap_err("reading from the JL updater")?;
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

impl Drop for Usb {
    fn drop(&mut self) {
        let _ = self.control(Self::REQ_OPEN, 0);
    }
}

/// JieLi's virtual COM port (Windows).
struct Com(Box<dyn serialport::SerialPort>);

impl Com {
    fn open(path: &str) -> Result<Self> {
        let port = serialport::new(path, 9600)
            .open()
            .wrap_err_with(|| format!("opening the JL updater at {path}"))?;
        Ok(Self(port))
    }

    fn set_baud(&mut self, baud: u32) -> Result<()> {
        self.0
            .set_baud_rate(baud)
            .wrap_err_with(|| format!("setting the JL updater to {baud} baud"))
    }

    fn write(&mut self, mut data: &[u8], timeout: Duration) -> Result<bool> {
        use std::io::{ErrorKind, Write};
        let deadline = Instant::now() + timeout;
        while !data.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left < Duration::from_millis(1) {
                return Ok(false);
            }
            self.0.set_timeout(left)?;
            match self.0.write(data) {
                Ok(n) => data = &data[n..],
                Err(e) if e.kind() == ErrorKind::TimedOut => return Ok(false),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e).wrap_err("writing to the JL updater"),
            }
        }
        Ok(true)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        use std::io::{ErrorKind, Read};
        self.0.set_timeout(timeout.max(Duration::from_millis(1)))?;
        match self.0.read(buf) {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == ErrorKind::TimedOut => Ok(0),
            Err(e) => Err(e).wrap_err("reading from the JL updater"),
        }
    }
}
