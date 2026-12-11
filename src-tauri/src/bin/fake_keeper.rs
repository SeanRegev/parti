//! Test stand-in for the keeper (`ARCHAPP_KEEPER`). Files in the folder `FAKE_KEEPER_DIR`:
//! `<command>.out` is printed as the answer (no file: exit 3); `log.txt` gets one line per call
//! with its arguments. `FAKE_KEEPER_SLEEP_MS` makes it slow, like a stuck keeper.

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(ms) = std::env::var("FAKE_KEEPER_SLEEP_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let dir = std::path::PathBuf::from(std::env::var("FAKE_KEEPER_DIR").unwrap_or_default());
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("log.txt"))
    {
        let _ = writeln!(log, "{}", args.join(" "));
    }
    let command = args.first().cloned().unwrap_or_default();
    match std::fs::read_to_string(dir.join(format!("{command}.out"))) {
        Ok(text) => print!("{text}"),
        Err(_) => std::process::exit(3),
    }
}
