//! The serial console on the USB serial port (ESP32-C3's built-in USB):
//! WiFi setup, web password, status, restart. Works from boot on, also while
//! the setup access point is open. Line editing and commands:
//! `openebus_device::console`.
//!
//! The same port speaks Improv Wi-Fi (`openebus_device::improv`): the web
//! flasher sets up the WiFi through it right after an install.

use core::sync::atomic::{AtomicU32, Ordering};

use embassy_time::Instant;
use embedded_io_async::Read;
use esp_hal::Async;
use esp_hal::usb::usb_serial_jtag::UsbSerialJtagRx;
use esp_println::print;
use openebus_device::console::{Command, HELP, Input, LineEditor, parse};
use openebus_device::improv::{self, Demux, Push, Rpc, State};

use crate::{auth, board, bus, config, wifi};

const PROMPT: &str = "openebus> ";

/// The station IP address once WiFi is connected (0 before), for `status`.
pub static IP: AtomicU32 = AtomicU32::new(0);

#[embassy_executor::task]
pub async fn run(mut rx: UsbSerialJtagRx<'static, Async>) {
    let mut editor = LineEditor::new();
    let mut demux = Demux::new();
    let mut buf = [0u8; 32];
    loop {
        // the USB serial port cannot fail to read
        let Ok(n) = rx.read(&mut buf).await;
        for &byte in &buf[..n] {
            let bytes = match demux.push(byte) {
                Push::Held => continue,
                Push::Rpc(rpc) => {
                    improv_rpc(rpc).await;
                    continue;
                }
                Push::Console(bytes) => bytes,
            };
            for byte in bytes {
                match editor.push(byte) {
                    Input::None => {}
                    Input::Echo(text) => print!("{text}"),
                    Input::Line(line) => {
                        print!("\r\n");
                        execute(parse(&line)).await;
                        print!("{PROMPT}");
                    }
                }
            }
        }
    }
}

/// Writes an Improv packet in one piece (log lines cannot get between).
fn send(packet: &[u8]) {
    esp_println::Printer::write_bytes(packet);
}

/// The adapter's address once on the network.
fn url() -> Option<alloc::string::String> {
    let ip = IP.load(Ordering::Relaxed);
    (ip != 0 && crate::leds::WIFI_CONNECTED.load(core::sync::atomic::Ordering::Relaxed))
        .then(|| alloc::format!("http://{}/", core::net::Ipv4Addr::from(ip)))
}

/// Answers an Improv command.
async fn improv_rpc(rpc: Rpc) {
    match rpc {
        Rpc::CurrentState => match url() {
            Some(url) => {
                send(&improv::current_state(State::Provisioned));
                send(&improv::rpc_result(improv::CMD_CURRENT_STATE, &[&url]));
            }
            None => send(&improv::current_state(State::Ready)),
        },
        Rpc::Info => send(&improv::rpc_result(
            improv::CMD_INFO,
            &[
                "openebus",
                crate::VERSION,
                improv::chip_family(crate::image::CHIP_ID),
                board::NAME,
            ],
        )),
        Rpc::WifiNetworks => {
            // setup mode: its last scan; connected: a scan now (reused for
            // 10 s); otherwise none, and the browser asks for the name
            for net in esp_hal_wifimanager::scan().await {
                let rssi = alloc::format!("{}", net.rssi);
                let secured = if net.secured { "YES" } else { "NO" };
                send(&improv::rpc_result(
                    improv::CMD_WIFI_NETWORKS,
                    &[&net.ssid, &rssi, secured],
                ));
            }
            send(&improv::rpc_result(improv::CMD_WIFI_NETWORKS, &[]));
        }
        Rpc::WifiSettings { ssid, password } => improv_wifi(&ssid, &password).await,
        Rpc::Other(_) => send(&improv::error_state(improv::Error::UnknownCommand)),
        Rpc::Invalid => send(&improv::error_state(improv::Error::InvalidRpc)),
    }
}

/// Joins the network the web flasher sent.
async fn improv_wifi(ssid: &str, password: &str) {
    if openebus_device::console::validate_wifi(ssid, password).is_err() {
        send(&improv::error_state(improv::Error::InvalidRpc));
        return;
    }
    send(&improv::error_state(improv::Error::None));
    send(&improv::current_state(State::Provisioning));
    if !esp_hal_wifimanager::provisioning() {
        // a network is saved and in use: save the new one and restart (the
        // browser loses the port then, the adapter joins the new network)
        match wifi::save(ssid, password).await {
            Ok(()) => {
                log::info!("Improv: new WiFi network saved, restarting to join it");
                wifi::restart_after(300).await;
            }
            Err(_) => send(&improv::error_state(improv::Error::Unknown)),
        }
        return;
    }
    log::info!("Improv: joining {ssid:?}");
    match esp_hal_wifimanager::provision(ssid, password).await {
        Ok(ip) => {
            if let Some(ip) = ip {
                // main stores it too, a moment later
                IP.store(u32::from(ip), Ordering::Relaxed);
            }
            let url = ip
                .map(|ip| alloc::format!("http://{ip}/"))
                .unwrap_or_default();
            send(&improv::current_state(State::Provisioned));
            send(&improv::rpc_result(improv::CMD_WIFI_SETTINGS, &[&url]));
        }
        Err(e) => {
            log::warn!("Improv: could not join {ssid:?}: {e:?}");
            send(&improv::error_state(improv::Error::UnableToConnect));
            send(&improv::current_state(State::Ready));
        }
    }
}

async fn execute(command: Command) {
    match command {
        Command::Nothing => {}
        Command::Help => print!("{HELP}"),
        Command::Status => status(),
        Command::Wifi { ssid, password } => match wifi::save(&ssid, &password).await {
            Ok(()) => {
                print!("saved; restarting to connect to {ssid:?}\r\n");
                wifi::restart_after(300).await;
            }
            Err(e) => print!("error: {e}\r\n"),
        },
        Command::WifiForget => match wifi::forget().await {
            Ok(()) => {
                print!("forgotten; restarting into the setup access point\r\n");
                wifi::restart_after(300).await;
            }
            Err(e) => print!("error: {e}\r\n"),
        },
        Command::Password(password) => {
            match auth::set_password(auth::PasswordOp::Plain(password), &auth::Caller::CONSOLE)
                .await
            {
                Ok(()) => print!("web password set\r\n"),
                Err(e) => print!("error: {e}\r\n"),
            }
        }
        Command::PasswordClear => {
            match auth::set_password(auth::PasswordOp::Remove(None), &auth::Caller::CONSOLE).await {
                Ok(()) => print!("web password removed: the web interface is open\r\n"),
                Err(e) => print!("error: {e}\r\n"),
            }
        }
        Command::FactoryReset { keep_wifi } => {
            if let Some(secs) = crate::rollback::trial_remaining() {
                print!("error: {}\r\n", crate::rollback::trial_refusal(secs));
                return;
            }
            match crate::factory::reset(keep_wifi).await {
                Ok(n) => {
                    print!("{n} settings deleted; restarting\r\n");
                    wifi::restart_after(300).await;
                }
                Err(e) => print!("error: {e}\r\n"),
            }
        }
        Command::Reboot => {
            print!("restarting\r\n");
            wifi::restart_after(300).await;
        }
        Command::OwnerKeys => {
            let keys = crate::trust::owner_keys();
            if keys.is_empty() {
                print!("no owner keys (add one: owner-key add <key id> <name>)\r\n");
            }
            for (slot, key) in keys {
                print!(
                    "{slot}: {} {}\r\n",
                    openebus_api::auth::hex(&key.id),
                    key.name
                );
            }
        }
        Command::OwnerKeyAdd { id, name } => match crate::trust::add(id, &name).await {
            Ok(slot) => print!("owner key {name:?} added in slot {slot}\r\n"),
            Err(e) => print!("error: {e}\r\n"),
        },
        Command::OwnerKeyRemove(slot) => match crate::trust::remove(slot).await {
            Ok(key) => print!("owner key {:?} removed\r\n", key.name),
            Err(e) => print!("error: {e}\r\n"),
        },
        Command::Invalid(message) => print!("{message}\r\n"),
    }
}

fn status() {
    let uptime = Instant::now().as_secs();
    let ip = IP.load(Ordering::Relaxed);
    let (stats, _) = bus::stats();
    let config = config::get();
    print!(
        "openebus-firmware {}\r\nboard:      {}\r\nuptime:     {}d {:02}:{:02}:{:02}\r\n",
        crate::FULL_VERSION,
        board::NAME,
        uptime / 86400,
        uptime / 3600 % 24,
        uptime / 60 % 60,
        uptime % 60
    );
    print!("signature:  {}\r\n", crate::image::signature_text());
    print!("secure ver: {}\r\n", esp_bootloader_esp_idf::SECURE_VERSION);
    let sb = crate::secure_boot::state();
    print!(
        "secure boot: {}\r\n",
        crate::trust::with_keys(|ids, names| sb.summary(ids, names))
    );
    if sb.enabled {
        print!("  eFuse secure version {}\r\n", sb.secure_version);
        print!(
            "  image signed by a chip key: {}\r\n",
            match crate::image::chip_signed() {
                None => "checking",
                Some(true) => "yes",
                Some(false) => "NO (the bootloader would refuse this image)",
            }
        );
    }
    if let Some(warning) = sb.warning() {
        print!("{warning}\r\n");
    }
    match (ip, wifi::ssid()) {
        (0, Some(ssid)) => print!("wifi:       {ssid:?}, not connected\r\n"),
        (0, None) => print!("wifi:       no network saved (setup access point)\r\n"),
        (ip, ssid) => print!(
            "wifi:       {:?}, ip {}\r\n",
            ssid.unwrap_or_default(),
            core::net::Ipv4Addr::from(ip)
        ),
    }
    let (image, slot) = crate::image_and_slot_size();
    let free = esp_alloc::HEAP.free();
    print!(
        "memory:     heap {} of {} KB used (at most {} KB), stack at most {} of {} KB, RAM {} KB, firmware {} of {} KB\r\n",
        esp_alloc::HEAP.used() / 1024,
        (esp_alloc::HEAP.used() + free) / 1024,
        crate::memstats::heap_peak() / 1024,
        crate::memstats::stack().1 / 1024,
        crate::memstats::stack().0 / 1024,
        crate::RAM_TOTAL / 1024,
        image.map_or(0, |b| b.div_ceil(1024)),
        slot.map_or(0, |b| b / 1024)
    );
    print!(
        "password:   {}\r\naddress:    {:02x}, sending {}\r\neBUS:       signal {}, {} bytes, {} telegrams, {} unanswered, {} rejected, {} failed\r\n",
        if auth::password_set() {
            "set"
        } else {
            "not set"
        },
        config.address.0,
        if config.tx_enabled {
            "enabled"
        } else {
            "disabled"
        },
        if stats.signal { "present" } else { "none" },
        stats.bytes,
        stats.decoded,
        stats.unanswered,
        stats.rejected,
        stats.failed
    );
}
