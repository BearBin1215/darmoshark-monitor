#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod diagnostic;
mod hid;
mod monitor;
mod protocol;
mod tray;

use std::{
    ptr::{null, null_mut},
    sync::mpsc,
    thread,
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
        UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
    },
    core::w,
};

fn main() {
    if let Err(error) = run() {
        let message: Vec<u16> = error.encode_utf16().chain(Some(0)).collect();
        unsafe {
            MessageBoxW(
                null_mut(),
                message.as_ptr(),
                w!("M3 V2 电量监视器"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--diagnose") {
        let path = args
            .get(1)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "darmoshark-diagnostic.txt".into());
        return diagnostic::save(&path);
    }
    if !args.is_empty() {
        return Ok(());
    }
    let mutex = unsafe {
        CreateMutexW(
            null(),
            0,
            w!(r"Local\DarmosharkMonitor.Tray.SingleInstance"),
        )
    };
    if mutex.is_null() {
        return Err(format!(
            "无法创建运行锁：{}",
            std::io::Error::last_os_error()
        ));
    }
    let _mutex = hid::Handle(mutex);
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Ok(());
    }
    let control = monitor::Control::new()?;
    let (commands, command_rx) = mpsc::channel();
    let (ready, ready_rx) = mpsc::channel();
    let worker_control = control.clone();
    let worker = thread::Builder::new()
        .name("mouse-status".into())
        .spawn(move || monitor::run(worker_control, ready_rx))
        .map_err(|e| e.to_string())?;
    let relay = thread::Builder::new()
        .name("tray-commands".into())
        .spawn(move || control.relay(command_rx))
        .map_err(|e| e.to_string())?;
    let result = tray::run(
        tray::TraySnapshot {
            percent: None,
            charging: false,
            status: "正在连接鼠标".into(),
        },
        commands.clone(),
        ready,
    );
    let _ = commands.send(tray::TrayCommand::Quit);
    let _ = relay.join();
    let _ = worker.join();
    result
}
