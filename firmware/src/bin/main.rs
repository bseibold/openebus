#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use core::fmt::Write as _;
use core::sync::atomic::Ordering;

use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_net::StackResources;
use embassy_time::{Duration, Timer};
use esp_backtrace as _;
use esp_hal::clock::CpuClock;
use esp_hal::interrupt::Priority;
use esp_hal::timer::timg::TimerGroup;
use esp_hal_wifimanager::{Nvs, WifiManager, WmSettings};
use esp_rtos::embassy::InterruptExecutor;
use log::{error, info};
use openebus_firmware::{
    auth, board, bus, config, console, http, leds, netlog, rollback, status_log, take_board,
    updates, watchdog, wifi,
};
use static_cell::StaticCell;

extern crate alloc;

// This creates a default app-descriptor required by the esp-idf bootloader.
// For more information see: <https://docs.espressif.com/projects/esp-idf/en/stable/esp32/api-reference/system/app_image_format.html#application-description>
esp_bootloader_esp_idf::esp_app_desc!();

#[allow(
    clippy::large_stack_frames,
    reason = "it's not unusual to allocate larger buffers etc. in main"
)]
#[esp_rtos::main]
#[cfg_attr(feature = "test-hang-boot", allow(unreachable_code))]
async fn main(spawner: Spawner) -> ! {
    // WiFi needs ~50 KB, provisioning (AP + captive portal) another ~35 KB.
    // First: laying out the RTC memory for the log needs the heap.
    // all of the RAM the bootloader used (`dram2_seg` of esp-hal's memory.x)
    #[cfg(feature = "esp32c3")]
    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 66320);
    #[cfg(any(feature = "esp32c6", feature = "esp32c5"))]
    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 65536);
    esp_alloc::heap_allocator!(size: 72 * 1024);
    openebus_firmware::memstats::paint();
    netlog::init();

    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0, peripherals.FROM_CPU_INTR0);
    // hardware watchdog (esp-hal disabled it in init): armed before anything
    // that can block, fed by a task from the start, also during WiFi setup
    let wdt = watchdog::start(timg0.wdt);
    spawner.spawn(watchdog::run(wdt).expect("spawn watchdog"));

    let board = take_board!(peripherals);
    openebus_firmware::hwsha::init(peripherals.SHA).await;
    let flash_size = openebus_firmware::init_flash();
    openebus_firmware::measure_image();
    openebus_firmware::flashmap::init();
    openebus_firmware::defs::init();
    info!(
        "openebus-firmware {} on {}, flash {} KB",
        openebus_firmware::FULL_VERSION,
        board::NAME,
        flash_size / 1024
    );

    // --- NVS (shared with the WiFi setup) and the rollback check ---

    let nvs = match Nvs::new(peripherals.FLASH) {
        Ok(nvs) => Some(nvs),
        Err(e) => {
            error!("NVS unavailable, settings will not be saved: {e:?}");
            None
        }
    };
    // A new firmware (first boot after an update) is on trial; one that
    // started before without confirming itself is rolled back here (does not
    // return). Before anything that can hang, WiFi first of all.
    if let Some(required) = rollback::boot(nvs).await {
        spawner.spawn(rollback::trial(required).expect("spawn trial"));
    }

    // --- settings ---

    config::load(nvs).await;
    auth::load().await;
    openebus_firmware::trust::load().await;
    wifi::load().await;
    updates::load().await;
    openebus_firmware::values::load().await;
    openebus_firmware::mqtt::load().await;

    // serial console on the USB serial port (WiFi setup, password)
    let (usb_rx, _usb_tx) =
        esp_hal::usb::usb_serial_jtag::UsbSerialJtag::new(peripherals.USB_DEVICE)
            .into_async()
            .split();
    spawner.spawn(console::run(usb_rx).expect("spawn console"));

    // --- eBUS (started first: keeps listening while WiFi is being set up) ---

    // The TX pin stays unconfigured (as after reset) until sending is enabled.
    bus::init(board.ebus_uart, board.ebus_rx, peripherals.IO_MUX);
    // The protocol driver runs in an interrupt-mode executor, above the
    // thread-mode tasks: a long computation there (the TLS certificate check
    // of MQTT, up to 6 s with P-384; the image signature check at boot)
    // would otherwise stall it, the RX queue (64 bytes, 0.27 s of bus
    // traffic) would overflow, and a telegram of ours could break off after
    // winning arbitration. Reception itself is in the UART interrupt.
    static BUS_EXECUTOR: StaticCell<InterruptExecutor<1>> = StaticCell::new();
    let bus_spawner = BUS_EXECUTOR
        .init(InterruptExecutor::new(peripherals.FROM_CPU_INTR1))
        .start(Priority::Priority1);
    bus_spawner.spawn(bus::run(Some(board.ebus_tx)).expect("spawn eBUS driver"));
    spawner.spawn(openebus_firmware::values::run().expect("spawn decoder"));
    spawner.spawn(openebus_firmware::migrate::run().expect("spawn partition migration"));
    #[cfg(feature = "test-replay")]
    spawner.spawn(openebus_firmware::replay::run().expect("spawn replay"));
    spawner.spawn(
        leds::run(
            board.led_bus,
            board.led_network,
            board.led_error,
            board.button,
        )
        .expect("spawn LEDs"),
    );

    // --- WiFi: saved network, or provisioning AP "openebus-<MAC>" with captive portal ---

    let mut settings = WmSettings {
        // per attempt to connect to the saved network
        wifi_conn_timeout: Duration::from_secs(30),
        // while provisioning, reboot after this time to retry the saved network
        // (e.g. after a router outage)
        esp_reset_timeout: Some(Duration::from_secs(600)),
        // reboot after provisioning: frees the provisioning memory
        esp_restart_after_connection: true,
        ..Default::default()
    };
    settings.ssid.clear();
    let _ = write!(
        settings.ssid,
        "openebus-{:06X}",
        esp_hal_wifimanager::get_efuse_mac() & 0xFF_FFFF
    );
    info!(
        "WiFi: connecting (provisioning AP / hostname: {})",
        settings.ssid
    );

    // sockets: DHCP, DNS, log, update client, MQTT, HTTP workers
    static RESOURCES: StaticCell<StackResources<{ 5 + http::WORKERS }>> = StaticCell::new();
    let resources = RESOURCES.init(StackResources::new());

    static WIFI: StaticCell<WifiManager> = StaticCell::new();
    let mut status = status_log::StatusLog::default();
    let connect =
        esp_hal_wifimanager::init_wm_with(settings, &spawner, nvs, peripherals.WIFI, resources);
    // status lines also while waiting for WiFi (or for the setup via the AP)
    let connected = match select(connect, status.without_wifi()).await {
        Either::First(result) => result,
        Either::Second(never) => never,
    };
    let wifi = match connected {
        Ok(wifi) => WIFI.init(wifi),
        Err(e) => {
            error!("WiFi init failed: {e:?}, restarting in 10 s");
            Timer::after_secs(10).await;
            leds::restart().await;
        }
    };
    info!("WiFi connected, ip {}", wifi.ip());
    leds::WIFI_CONNECTED.store(true, Ordering::Relaxed);
    console::IP.store(u32::from(wifi.ip()), core::sync::atomic::Ordering::Relaxed);

    let stack = wifi.stack();
    spawner.spawn(netlog::server(stack).expect("spawn log server"));
    for _ in 0..http::WORKERS {
        spawner.spawn(http::server(stack, wifi).expect("spawn HTTP server"));
    }
    info!(
        "api: ws://{ip}/ws / log: nc {ip} {port} / status: http://{ip}/ / update: http://{ip}/update",
        ip = wifi.ip(),
        port = netlog::PORT,
    );

    openebus_firmware::secure_boot::log_state();
    #[cfg(feature = "bench-pbkdf2")]
    openebus_firmware::hwsha::bench().await;

    spawner.spawn(updates::run(stack, wifi).expect("spawn updates"));
    let mac = esp_hal_wifimanager::get_efuse_mac().to_be_bytes();
    let mac = [mac[2], mac[3], mac[4], mac[5], mac[6], mac[7]];
    spawner.spawn(openebus_firmware::mqtt::run(stack, mac).expect("spawn MQTT"));

    // check the signature of our own image in flash (takes a few seconds)
    spawner.spawn(openebus_firmware::image::self_check().expect("spawn self-check"));

    #[cfg(feature = "test-hang-boot")]
    {
        Timer::after_secs(20).await;
        log::warn!("test hook: hanging before the boot is confirmed (rollback test)");
        Timer::after_millis(200).await;
        openebus_firmware::watchdog::hang();
    }

    // WiFi state for the LEDs every second, a status line every minute
    let mut seconds = 0u64;
    loop {
        leds::WIFI_CONNECTED.store(wifi.rssi().is_some(), Ordering::Relaxed);
        if seconds.is_multiple_of(status_log::INTERVAL.as_secs()) {
            status.log(Some(wifi));
        }
        seconds += 1;
        Timer::after_secs(1).await;
    }
}
