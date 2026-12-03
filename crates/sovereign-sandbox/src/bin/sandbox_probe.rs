use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut sleep_ms: Option<u64> = None;
    let mut host_read: Option<String> = None;
    let mut net_target = String::from("192.0.2.1:80");
    let mut echo_vals: Vec<String> = Vec::new();
    let mut env_keys: Vec<String> = Vec::new();
    let mut flood_bytes: Option<usize> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--sleep-ms" => {
                i += 1;
                if i < args.len() {
                    sleep_ms = args[i].parse().ok();
                }
            }
            "--host-read" => {
                i += 1;
                if i < args.len() {
                    host_read = Some(args[i].clone());
                }
            }
            "--net-target" => {
                i += 1;
                if i < args.len() {
                    net_target = args[i].clone();
                }
            }
            "--echo" => {
                i += 1;
                if i < args.len() {
                    echo_vals.push(args[i].clone());
                }
            }
            "--env-key" => {
                i += 1;
                if i < args.len() {
                    env_keys.push(args[i].clone());
                }
            }
            "--flood-bytes" => {
                i += 1;
                if i < args.len() {
                    flood_bytes = args[i].parse().ok();
                }
            }
            _ => {}
        }
        i += 1;
    }

    if let Some(ms) = sleep_ms {
        println!("SLEEP_START:{ms}");
        std::thread::sleep(Duration::from_millis(ms));
        println!("SLEEP_DONE");
        return;
    }

    if let Some(n) = flood_bytes {
        let out_chunk = "A".repeat(n);
        let err_chunk = "E".repeat(n);
        print!("{out_chunk}");
        eprint!("{err_chunk}");
        return;
    }

    for val in echo_vals {
        println!("ECHO:{val}");
    }

    if !env_keys.is_empty() {
        for key in env_keys {
            match std::env::var(&key) {
                Ok(val) => println!("ENV:{key}={val}"),
                Err(_) => println!("ENV:{key}=MISSING"),
            }
        }
        return;
    }

    match fs::write("sandbox_verified.txt", "CALC_OK=42") {
        Ok(()) => println!("WORKDIR_WRITE:OK"),
        Err(e) => println!("WORKDIR_WRITE:FAIL:{e}"),
    }

    let addr: SocketAddr = net_target
        .parse()
        .unwrap_or_else(|_| "192.0.2.1:80".parse().unwrap());
    match TcpStream::connect_timeout(&addr, Duration::from_millis(1500)) {
        Ok(_) => println!("NET:LEAKED"),
        Err(e) => println!("NET:BLOCKED:{:?}:{e}", e.kind()),
    }

    if let Some(path) = host_read {
        match fs::read_to_string(&path) {
            Ok(data) => println!("HOST_READ:LEAKED:{data}"),
            Err(e) => println!("HOST_READ:BLOCKED:{:?}:{e}", e.kind()),
        }
    }
}
