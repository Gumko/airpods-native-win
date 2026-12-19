mod audio;
mod ble_scan;
mod pnp;
mod smtc;

struct CliOptions {
    seconds: u64,
    all_apple: bool,
    show_raw: bool,
    no_ble: bool,
    show_mac: bool,
    all_audio: bool,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            seconds: 12,
            all_apple: false,
            show_raw: false,
            no_ble: false,
            show_mac: false,
            all_audio: false,
        }
    }
}

fn parse_args() -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seconds" | "-s" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--seconds requires an integer value".to_string())?;
                opts.seconds = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --seconds value: {val}"))?;
            }
            "--all-apple" => opts.all_apple = true,
            "--raw" => opts.show_raw = true,
            "--no-ble" => opts.no_ble = true,
            "--show-mac" => opts.show_mac = true,
            "--all-audio" => opts.all_audio = true,
            "--help" | "-h" => {
                println!(
                    "airpods-probe — Phase 0 read-only diagnostic CLI for Apple AirPods on Windows 11\n\
                     \n\
                     USAGE:\n\
                       airpods-probe [OPTIONS]\n\
                     \n\
                     OPTIONS:\n\
                       -s, --seconds <N>   BLE scan duration in seconds (default: 12, 0 = continuous)\n\
                           --all-apple     Show all Apple 0x004C Continuity packets (not only 0x07)\n\
                           --raw           Print every packet without deduplication\n\
                           --no-ble        Skip live BLE scan (PnP, CoreAudio, SMTC only)\n\
                           --show-mac      Show full Bluetooth MAC addresses instead of masked\n\
                           --all-audio     List all CoreAudio endpoints (not only AirPods + defaults)\n\
                       -h, --help          Show this help"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other} (use --help)")),
        }
    }

    Ok(opts)
}

fn main() {
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
    let runtime = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    let opts = match parse_args() {
        Ok(o) => o,
        Err(msg) => {
            eprintln!("error: {msg}");
            std::process::exit(2);
        }
    };

    println!("airpods-probe v{}", env!("CARGO_PKG_VERSION"));
    pnp::print_pnp_report(opts.show_mac);
    audio::print_audio_report(opts.all_audio);
    smtc::print_smtc_report();

    if !opts.no_ble
        && let Err(err) = ble_scan::run_ble_scan(opts.seconds, opts.all_apple, opts.show_raw)
    {
        eprintln!("  BLE scan failed: {err}");
        std::process::exit(1);
    }
    if runtime.is_ok() {
        unsafe { RoUninitialize() };
    }
}
