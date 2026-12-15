//! eBUS hardware: timestamped reception and timed arbitration in interrupts;
//! the protocol logic is `openebus_device::driver::Driver`, run by [`run`].
//!
//! - The UART receive interrupt (highest priority, in RAM) reads every byte.
//!   When arbitration is armed and the byte is a `SYN`, it writes the master
//!   address at the time given by `openebus_device::timing::plan`.
//! - A GPIO interrupt on the RX pin timestamps the start edge of each byte.

use core::cell::{Cell, RefCell};

use critical_section::{CriticalSection, Mutex};
use ebus_protocol::symbols::SYN;
use embassy_futures::select::{Either4, select4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::pubsub::PubSubChannel;
use embassy_time::Timer;
use esp_hal::Blocking;
use esp_hal::gpio::interconnect::OutputSignal;
use esp_hal::gpio::{
    AnyPin, Event as PinEvent, Flex, Input as GpioInput, InputConfig, Io, Level, Pull,
};
use esp_hal::interrupt::Priority;
use esp_hal::peripherals::{IO_MUX, SYSTIMER, UART1};
use esp_hal::time::Instant;
use esp_hal::timer::systimer::SystemTimer;
use esp_hal::uart::{AnyUart, Config as UartConfig, RxConfig, Uart, UartInterrupt};
use esp_hal::{handler, ram};
use log::{error, info, warn};
use openebus_api::FromDevice;
use openebus_device::api::SendRequest;
use openebus_device::driver::{Driver, DriverStats, Input, Output as DriverOutput};
use openebus_device::status::Losses;
use openebus_device::timing::{self, ArbitrationPlan, ArbitrationStats};

use crate::{board, config};

/// eBUS bit rate (§2).
const BAUDRATE: u32 = 2400;

/// At most one receive error warning per this time (they are counted).
const RX_ERROR_LOG_INTERVAL_US: u64 = 60_000_000;

/// Simultaneous HTTP connections (= HTTP workers), each WebSocket API client
/// included for as long as it is connected. Each costs about 6 KB of RAM
/// (static) plus about 2 KB of heap while busy.
pub const MAX_CLIENTS: usize = 8;

/// Simultaneous WebSocket API clients: fewer than [`MAX_CLIENTS`], so page
/// loads and API calls always find a free HTTP worker (a browser loads the
/// interface over several connections). More get HTTP 503.
pub const MAX_API_CLIENTS: usize = MAX_CLIENTS - 3;

/// Subscribers of [`EVENTS`]: the API connections and the decoder
/// (`values`).
const SUBSCRIBERS: usize = MAX_API_CLIENTS + 1;

/// Slots in [`EVENTS`] (each about 64 bytes).
const EVENT_RING: usize = 32;

/// Messages for all API connections: telegrams, status, settings. One ring
/// shared by all subscribers; a subscriber that falls more than its size
/// behind loses the oldest (reported to the client as `missed`).
pub static EVENTS: PubSubChannel<CriticalSectionRawMutex, FromDevice, EVENT_RING, SUBSCRIBERS, 1> =
    PubSubChannel::new();

/// A connection's subscription to [`EVENTS`].
pub type EventSubscriber = embassy_sync::pubsub::Subscriber<
    'static,
    CriticalSectionRawMutex,
    FromDevice,
    EVENT_RING,
    SUBSCRIBERS,
    1,
>;

/// Results a connection may wait for at once: more sends are refused
/// (`queue_full`), so its [`Mailbox`] never overflows and no result is lost.
pub const PENDING_PER_CLIENT: usize = 4;

/// Results for one API connection, apart from [`EVENTS`] so that bus traffic
/// cannot push them out.
pub struct Mailbox {
    /// The connection's id, 0 = free.
    owner: Mutex<Cell<u32>>,
    queue: Channel<CriticalSectionRawMutex, FromDevice, PENDING_PER_CLIENT>,
}

static MAILBOXES: [Mailbox; MAX_API_CLIENTS] = [const {
    Mailbox {
        owner: Mutex::new(Cell::new(0)),
        queue: Channel::new(),
    }
}; MAX_API_CLIENTS];

impl Mailbox {
    /// Takes a free mailbox for connection `conn` (not 0), released on drop.
    pub fn claim(conn: u32) -> Option<&'static Mailbox> {
        critical_section::with(|cs| {
            let mailbox = MAILBOXES.iter().find(|m| m.owner.borrow(cs).get() == 0)?;
            mailbox.owner.borrow(cs).set(conn);
            Some(mailbox)
        })
    }

    pub async fn receive(&self) -> FromDevice {
        self.queue.receive().await
    }

    /// Frees the mailbox; results still arriving for the connection are dropped.
    pub fn release(&self) {
        critical_section::with(|cs| {
            self.owner.borrow(cs).set(0);
            while self.queue.try_receive().is_ok() {}
        });
    }
}

/// Publishes a message to one API connection (`to`) or all of them. A
/// broadcast is dropped for a client that is too slow; a message for a
/// connection that has gone is dropped.
pub fn publish(to: Option<u32>, msg: FromDevice) {
    let Some(conn) = to else {
        EVENTS.immediate_publisher().publish_immediate(msg);
        return;
    };
    critical_section::with(|cs| {
        let Some(mailbox) = MAILBOXES.iter().find(|m| m.owner.borrow(cs).get() == conn) else {
            return;
        };
        if mailbox.queue.try_send(msg).is_err() {
            // cannot happen while the client keeps to PENDING_PER_CLIENT
            let cell = LOSSES.borrow(cs);
            let mut l = cell.get();
            l.api_missed = l.api_missed.wrapping_add(1);
            cell.set(l);
        }
    });
}

/// Events lost on the way (see [`Losses`]).
static LOSSES: Mutex<Cell<Losses>> = Mutex::new(Cell::new(Losses {
    rx_dropped: 0,
    decoder_missed: 0,
    api_missed: 0,
}));

/// Events lost so far.
pub fn losses() -> Losses {
    critical_section::with(|cs| LOSSES.borrow(cs).get())
}

/// Counts lost events (no atomic add on the ESP32-C3).
pub fn count_loss(f: impl FnOnce(&mut Losses)) {
    critical_section::with(|cs| {
        let cell = LOSSES.borrow(cs);
        let mut l = cell.get();
        f(&mut l);
        cell.set(l);
    });
}

/// Queues a received byte (or error) for the driver; counts it if the queue
/// is full.
fn queue_input(cs: CriticalSection<'_>, input: Input) {
    if RX.try_send(input).is_err() {
        let cell = LOSSES.borrow(cs);
        let mut l = cell.get();
        l.rx_dropped = l.rx_dropped.wrapping_add(1);
        cell.set(l);
    }
}

/// Requests waiting to be sent.
pub static REQUESTS: Channel<CriticalSectionRawMutex, SendRequest, 8> = Channel::new();

static DRIVER_STATS: Mutex<Cell<DriverStats>> = Mutex::new(Cell::new(DriverStats {
    bytes: 0,
    decoded: 0,
    unanswered: 0,
    rejected: 0,
    failed: 0,
    rx_errors: 0,
    sent_ok: 0,
    sent_failed: 0,
    signal: false,
}));
/// Updated in place in the interrupt (a `RefCell`: the histograms are too
/// large to copy on every update).
static ARBITRATION_STATS: Mutex<RefCell<ArbitrationStats>> =
    Mutex::new(RefCell::new(ArbitrationStats::new()));

/// Counters for the status page.
pub fn stats() -> (DriverStats, ArbitrationStats) {
    critical_section::with(|cs| {
        (
            DRIVER_STATS.borrow(cs).get(),
            *ARBITRATION_STATS.borrow_ref(cs),
        )
    })
}

fn update_arbitration_stats(cs: CriticalSection<'_>, f: impl FnOnce(&mut ArbitrationStats)) {
    f(&mut ARBITRATION_STATS.borrow_ref_mut(cs));
}

// --- interrupt side ---

static RX: Channel<CriticalSectionRawMutex, Input, 64> = Channel::new();

struct Hw {
    uart: Uart<'static, Blocking>,
    rx_pin: Flex<'static>,
}

static HW: Mutex<RefCell<Option<Hw>>> = Mutex::new(RefCell::new(None));
/// Address to send at the next `SYN`.
static ARMED: Mutex<Cell<Option<u8>>> = Mutex::new(Cell::new(None));
/// Start edge of the byte being received (`None` until its first edge).
static BYTE_START: Mutex<Cell<Option<u64>>> = Mutex::new(Cell::new(None));
/// Start edge of the `SYN` after which the address was sent (for measuring its echo).
static ARBITRATION_SYN: Mutex<Cell<Option<u64>>> = Mutex::new(Cell::new(None));
/// Start edge of the last byte if it was a `SYN` (for measuring when other
/// masters start).
static LAST_SYN: Mutex<Cell<Option<u64>>> = Mutex::new(Cell::new(None));

/// The time in µs, the same as `Instant::now()`, read straight from the
/// system timer by code in RAM: the arbitration path (busy-wait, write,
/// timestamps) must not wait for code from flash, which costs about 13 µs
/// when it has dropped out of the cache. Unit 0 of the system timer at
/// 16 MHz (checked in [`init`]), as esp-hal's time base.
#[ram]
fn now_us() -> u64 {
    let systimer = SYSTIMER::regs();
    systimer.unit_op(0).write(|w| w.update().set_bit());
    while !systimer.unit_op(0).read().value_valid().bit_is_set() {}
    // low, high, low again: the same low word means no carry in between
    let value = systimer.unit_value(0);
    let mut lo_prev = value.lo().read().bits();
    loop {
        let lo = lo_prev;
        let hi = value.hi().read().bits();
        lo_prev = value.lo().read().bits();
        if lo == lo_prev {
            return ((u64::from(hi) << 32) | u64::from(lo)) >> 4;
        }
    }
}

/// Puts `byte` into the transmit FIFO of the eBUS UART (UART1 on every
/// board), straight into the register: no esp-hal code from flash on the
/// arbitration path. The FIFO is empty when the address is sent.
#[ram]
fn write_now(byte: u8) {
    UART1::regs()
        .fifo()
        .write(|w| unsafe { w.rxfifo_rd_byte().bits(byte) });
}

/// First edge of a byte: its start bit (§3).
#[handler(priority = Priority::max())]
#[ram]
fn on_rx_edge() {
    let now = now_us();
    critical_section::with(|cs| {
        if let Some(hw) = HW.borrow_ref_mut(cs).as_mut() {
            hw.rx_pin.clear_interrupt();
        }
        let start = BYTE_START.borrow(cs);
        if start.get().is_none() {
            start.set(Some(now));
        }
    });
}

#[handler(priority = Priority::max())]
#[ram]
fn on_uart() {
    critical_section::with(|cs| {
        let mut hw = HW.borrow_ref_mut(cs);
        let Some(hw) = hw.as_mut() else {
            return;
        };
        let mut buf = [0u8; 16];
        loop {
            let len = match hw.uart.read_buffered(&mut buf) {
                Ok(len) => len,
                Err(_) => {
                    queue_input(cs, Input::RxError);
                    0
                }
            };
            if len == 0 {
                break;
            }
            for &byte in &buf[..len] {
                let at = now_us();
                let start = BYTE_START.borrow(cs).take();
                let after_syn = LAST_SYN
                    .borrow(cs)
                    .replace(if byte == SYN { start } else { None });
                if let Some(syn_start) = ARBITRATION_SYN.borrow(cs).take() {
                    // this is the echo of our address
                    if let Some(echo_start) = start {
                        update_arbitration_stats(cs, |s| s.record_delay(syn_start, echo_start));
                    }
                } else if byte != SYN
                    && let (Some(syn_start), Some(start)) = (after_syn, start)
                {
                    // another master starts a telegram
                    update_arbitration_stats(cs, |s| s.others.record(syn_start, start));
                }
                queue_input(cs, Input::Byte { byte, at });

                if byte == SYN
                    && let Some(address) = ARMED.borrow(cs).get()
                {
                    arbitrate(cs, address, start, at);
                }
            }
        }
        hw.uart.clear_interrupts(UartInterrupt::RxFifoFull.into());
    });
}

/// Sends `address` after the `SYN` that started at `syn_start`, if still in
/// time; `handled`: when this interrupt took the `SYN` from the FIFO.
#[ram]
fn arbitrate(cs: CriticalSection<'_>, address: u8, syn_start: Option<u64>, handled: u64) {
    if let Some(syn_start) = syn_start {
        update_arbitration_stats(cs, |s| s.entry.record(syn_start, handled));
    }
    match timing::plan(syn_start, now_us(), board::ARBITRATION_ADVANCE_US) {
        ArbitrationPlan::Missed => update_arbitration_stats(cs, |s| s.missed += 1),
        ArbitrationPlan::SendAt(target) => {
            while now_us() < target {}
            write_now(address);
            let at = now_us();
            ARMED.borrow(cs).set(None);
            ARBITRATION_SYN.borrow(cs).set(syn_start);
            update_arbitration_stats(cs, |s| {
                s.attempts += 1;
                if let Some(syn_start) = syn_start {
                    s.written.record(syn_start, at);
                }
            });
            queue_input(cs, Input::ArbitrationSent { at });
        }
    }
}

fn send_byte(byte: u8) {
    critical_section::with(|cs| {
        if let Some(hw) = HW.borrow_ref_mut(cs).as_mut() {
            let _ = hw.uart.write(&[byte]);
        }
    });
}

/// Reads the board's TX line (input, no internal pull: a pull could switch
/// the transmitter on) a few times and compares it with
/// [`board::TX_OFF_LEVEL`]. A floating line (no pull resistor on the board)
/// reads at random; then the bus check after connecting still applies.
/// Result of [`tx_rests_off`] at boot (`None`: board without TX pin).
static TX_REST_OK: Mutex<Cell<Option<bool>>> = Mutex::new(Cell::new(None));

/// Whether the TX line rested at the transmitter-off level at boot.
pub fn tx_rest_ok() -> Option<bool> {
    critical_section::with(|cs| TX_REST_OK.borrow(cs).get())
}

async fn tx_rests_off(pin: &mut AnyPin<'static>) -> bool {
    let ok = check_tx_rest(pin).await;
    critical_section::with(|cs| TX_REST_OK.borrow(cs).set(Some(ok)));
    ok
}

async fn check_tx_rest(pin: &mut AnyPin<'static>) -> bool {
    // leaves the pin as an input without pull, like after reset
    let input = GpioInput::new(pin.reborrow(), InputConfig::default().with_pull(Pull::None));
    let mut levels = [Level::Low; 5];
    for level in &mut levels {
        Timer::after_micros(200).await;
        *level = input.level();
    }
    let expected = board::TX_OFF_LEVEL;
    let name = |l: Level| if l == Level::High { "high" } else { "low" };
    if levels.iter().all(|&l| l == expected) {
        info!(
            "eBUS TX line rests {} (transmitter off), as the board file expects",
            name(expected)
        );
        true
    } else {
        error!(
            "eBUS TX line reads {:?} at rest, the board file expects {} (TX polarity setting wrong?): sending disabled",
            levels.map(name),
            name(expected)
        );
        false
    }
}

/// Connects the TX pin to the UART (sending enabled for the first time).
fn attach_tx(pin: AnyPin<'static>) {
    let signal = OutputSignal::from(pin).with_output_inverter(board::EBUS_TX_INVERTED);
    critical_section::with(|cs| {
        let mut hw = HW.borrow_ref_mut(cs);
        if let Some(Hw { uart, rx_pin }) = hw.take() {
            *hw = Some(Hw {
                uart: uart.with_tx(signal),
                rx_pin,
            });
        }
    });
    info!("eBUS TX pin enabled");
}

/// Sets up UART and interrupts. The TX pin stays unconfigured until sending
/// is enabled (see [`run`]).
pub fn init(uart: AnyUart<'static>, rx: AnyPin<'static>, io_mux: IO_MUX<'static>) {
    // now_us() reads the system timer itself and assumes 16 MHz
    assert_eq!(
        SystemTimer::ticks_per_second(),
        16_000_000,
        "system timer not at 16 MHz: now_us() would be wrong"
    );
    let probe = Instant::now().duration_since_epoch().as_micros();
    let own = now_us();
    assert!(
        own.abs_diff(probe) < 100,
        "now_us() {own} differs from Instant::now() {probe}"
    );
    let mut rx_pin = Flex::new(rx);
    rx_pin.set_input_enable(true);
    let rx_signal = rx_pin
        .peripheral_input()
        .with_input_inverter(board::EBUS_RX_INVERTED);

    let uart_config = UartConfig::default()
        .with_baudrate(BAUDRATE)
        .with_rx(RxConfig::default().with_fifo_full_threshold(1));
    let mut uart = Uart::new(uart, uart_config)
        .expect("invalid eBUS UART config")
        .with_rx(rx_signal);
    uart.set_interrupt_handler(on_uart);
    uart.listen(UartInterrupt::RxFifoFull);

    let mut io = Io::new(io_mux);
    io.set_interrupt_handler(on_rx_edge);
    // the start bit is the first transition to LOW (§3)
    rx_pin.listen(if board::EBUS_RX_INVERTED {
        PinEvent::RisingEdge
    } else {
        PinEvent::FallingEdge
    });

    critical_section::with(|cs| HW.borrow(cs).replace(Some(Hw { uart, rx_pin })));
}

// --- task side ---

/// Runs the driver: feeds it bytes, requests, ticks and settings changes, and
/// carries out its outputs.
#[allow(
    clippy::large_stack_frames,
    reason = "the task future is built once at spawn, then lives in static task storage"
)]
#[embassy_executor::task]
pub async fn run(mut tx_pin: Option<AnyPin<'static>>) {
    // the board's TX line must rest at the transmitter-off level the board
    // file implies; otherwise the pin is never connected
    let tx_usable = match tx_pin.as_mut() {
        Some(pin) => tx_rests_off(pin).await,
        None => false,
    };
    let mut driver = if tx_usable {
        Driver::new(config::get())
    } else {
        Driver::without_tx(config::get())
    };
    let mut rx_errors = openebus_device::driver::WarnLimiter::default();
    info!(
        "eBUS driver running (address {:02x})",
        driver.config().address.0
    );
    loop {
        let wait_us = driver.wait_us(now_us());
        let accepts = driver.accepts_requests();
        let next_request = async {
            if accepts {
                REQUESTS.receive().await
            } else {
                core::future::pending().await
            }
        };

        let input = match select4(
            RX.receive(),
            next_request,
            Timer::after_micros(wait_us),
            config::CHANGED.wait(),
        )
        .await
        {
            Either4::First(input) => {
                if input == Input::RxError
                    && let Some(n) = rx_errors.hit(now_us(), RX_ERROR_LOG_INTERVAL_US)
                {
                    // without a bus (open input) this happens constantly
                    match n {
                        1 => warn!("eBUS receive error"),
                        n => warn!("eBUS receive errors: {n} since the last report"),
                    }
                }
                input
            }
            Either4::Second(request) => Input::Request(request),
            Either4::Third(()) => Input::Tick,
            Either4::Fourth(config) => Input::ConfigChanged(config),
        };
        driver.handle(input, now_us());

        while let Some(output) = driver.poll() {
            match output {
                DriverOutput::Arm(address) => {
                    critical_section::with(|cs| ARMED.borrow(cs).set(Some(address)));
                }
                DriverOutput::Cancel => {
                    critical_section::with(|cs| ARMED.borrow(cs).set(None));
                }
                DriverOutput::Send(byte) => send_byte(byte),
                DriverOutput::AttachTx => {
                    if let Some(pin) = tx_pin.take() {
                        attach_tx(pin);
                    }
                }
                DriverOutput::TxConfirmed => config::confirm_tx().await,
                DriverOutput::TxFailed => {
                    // the pin may be holding the bus down: save "off" and
                    // restart, which releases it (the restart is the only way
                    // to disconnect it from the UART)
                    crate::leds::TX_FAILED.store(true, core::sync::atomic::Ordering::Relaxed);
                    let config = config::tx_failed().await;
                    publish(None, FromDevice::Config(config));
                    crate::leds::restart().await;
                }
                DriverOutput::LedRx(on) | DriverOutput::LedTx(on) => {
                    if on {
                        crate::leds::bus_activity();
                    }
                }
                DriverOutput::Publish { to, msg } => publish(to, msg),
            }
        }
        let stats = driver.stats();
        critical_section::with(|cs| DRIVER_STATS.borrow(cs).set(stats));
    }
}
