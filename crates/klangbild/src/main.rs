//! Klangbild: see, inspect and audit audio signals.

mod action;
mod app;
mod appearance;
mod axis;
mod chrome;
mod command;
mod cursor;
mod demo;
mod document;
mod launcher;
mod layout;
mod lenient;
mod live;
mod local_time;
mod panels;
#[cfg(test)]
mod popups;
mod preferences;
mod reference;
mod render;
mod settings;
mod shares;
mod slice;
#[cfg(test)]
mod tasks;
mod theme;
mod time;
mod transfer;
mod wave;
mod wheel;
mod widgets;
mod window;
mod workspace;

use std::path::PathBuf;

use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup};
use klangbild_core::{Engine, Waker};

const HELP: &str = "\
Klangbild: see, inspect and audit audio signals

Usage: klangbild [options]

  --demo           use generated signals instead of real audio
  --config <file>  use this settings file
  --no-vsync       do not wait for the display; for remote and virtual screens
  --help           show this help
  --version        show the version";

/// The one place that decides where the data comes from. Returns the engine and whether it is the
/// demo. Also called when the user switches between the two.
fn start_engine(demo: bool, waker: Waker) -> (Box<dyn Engine>, bool) {
    if demo {
        (Box::new(demo::Demo::start(waker)), true)
    } else {
        (Box::new(klangbild_engine::start(waker)), false)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut demo = false;
    let mut vsync = true;
    let mut config = document::directory().join("workspace.json");
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.to_str() {
            Some("--demo") => demo = true,
            Some("--no-vsync") => vsync = false,
            Some("--config") => {
                config = PathBuf::from(arguments.next().ok_or("--config needs a file")?);
            }
            Some("--help" | "-h") => {
                println!("{HELP}");
                return Ok(());
            }
            Some("--version" | "-V") => {
                println!("klangbild {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            _ => return Err(format!("unknown option {}\n\n{HELP}", argument.display()).into()),
        }
    }

    let loaded = document::load(&config);
    let mut wgpu_options = WgpuConfiguration::default();
    if let WgpuSetup::CreateNew(setup) = &mut wgpu_options.wgpu_setup {
        setup.instance_descriptor.backends = wgpu::Backends::VULKAN;
    }
    if !vsync {
        wgpu_options.surface.present_mode = wgpu::PresentMode::AutoNoVsync;
    }
    let options = eframe::NativeOptions {
        viewport: app::main_viewport(&loaded.document),
        wgpu_options,
        ..Default::default()
    };
    eframe::run_native(
        "klangbild",
        options,
        Box::new(move |creation| {
            let launch = app::Launch {
                loaded,
                path: config,
                vsync,
                demo,
                start: start_engine,
            };
            let app = app::App::new(creation, launch)?;
            Ok(Box::new(app::Main::new(app)))
        }),
    )?;
    Ok(())
}
