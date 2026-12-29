#![windows_subsystem = "windows"]
//! Elevated companion of the task manager.
//!
//! Started with an operation it performs that one thing and exits with 0 or a Windows error code.
//! Started with `serve` it sends sensor readings to the app until the app has gone.

mod board;
mod cpu;
mod disks;
mod install;
mod net;
mod pipe;

use taskmgr_core::elevated::Op;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("serve") {
        install::remove_old_copies();
        std::process::exit(match pipe::serve() {
            Ok(()) => 0,
            Err(_) => 1,
        });
    }
    let code = match Op::from_args(&args) {
        // ERROR_INVALID_PARAMETER
        None => 87,
        Some(op) => {
            let r = match &op {
                Op::Sensors(on) => install::sensors(*on),
                Op::Replace(on) => install::replace(*on),
                Op::Update => install::update(),
                Op::Close => install::close(),
                Op::Remove => install::remove(),
                other => other.perform(),
            };
            match r {
                Ok(()) => 0,
                Err(e) => e.code().0,
            }
        }
    };
    std::process::exit(code);
}
