use clap::{Parser, Subcommand};
use lume_universal::config::{Config, DeviceLink, Mode};
use lume_universal::wire::Edge;
use lume_universal::{Options, adb, run};
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "lume-universal", about = "Lume Universal Control (desktop mouse and keyboard on Android, over USB)")]
struct Args {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Run the service (the default).
    Run,
    /// List Android devices on the USB cable.
    Devices,
    /// Show the configuration.
    Show,
    /// Put a device beyond an edge of a desktop output.
    Link {
        serial: String,
        #[arg(long)]
        output: String,
        /// left, right, top or bottom
        #[arg(long)]
        edge: String,
        #[arg(long, default_value_t = 24)]
        resist: u16,
        /// Android pointer speed setting, -7..=7 (default: read from the device)
        #[arg(long, allow_hyphen_values = true)]
        pointer_speed: Option<i32>,
        #[arg(long, default_value = "")]
        name: String,
    },
    /// Stop using a device.
    Unlink { serial: String },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let opts = Options::default();
    match Args::parse().cmd.unwrap_or(Cmd::Run) {
        Cmd::Run => run(opts).await?,
        Cmd::Devices => {
            let out = tokio::process::Command::new(adb::adb())
                .args(["devices", "-l"])
                .output()
                .await?;
            for d in adb::parse_devices(&String::from_utf8_lossy(&out.stdout)) {
                println!("{}\t{}", d.serial, d.model);
            }
        }
        Cmd::Show => {
            let cfg = Config::load(&opts.config)?;
            println!("{}", serde_json::to_string_pretty(&cfg)?);
        }
        Cmd::Link {
            serial,
            output,
            edge,
            resist,
            pointer_speed,
            name,
        } => {
            if Edge::parse(&edge).is_none() {
                return Err(format!("edge must be left, right, top or bottom, not {edge:?}").into());
            }
            let mut cfg = Config::load(&opts.config)?;
            cfg.devices.retain(|d| d.serial != serial);
            cfg.devices.push(DeviceLink {
                serial,
                name,
                mode: Mode::Universal,
                output,
                edge,
                resist,
                pointer_speed,
            });
            cfg.save(&opts.config)?;
            println!("saved {} (running service: send SIGHUP to reload)", opts.config.display());
        }
        Cmd::Unlink { serial } => {
            let mut cfg = Config::load(&opts.config)?;
            cfg.devices.retain(|d| d.serial != serial);
            cfg.save(&opts.config)?;
            println!("saved {}", opts.config.display());
        }
    }
    Ok(())
}
