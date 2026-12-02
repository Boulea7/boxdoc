//! A tiny workload generator for testing boxdoc against real containers.
//!
//! Build it as a static binary and import it as a one-file image, so tests
//! need no registry access:
//!
//! ```sh
//! scripts/build-test-image.sh   # creates the image `boxdoc-stress:test`
//! docker run --rm --memory 32m boxdoc-stress:test /stress mem 100   # gets OOM-killed
//! docker run --rm --cpus 0.2  boxdoc-stress:test /stress cpu 2      # gets throttled
//! ```

use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let num = |index: usize, default: u64| {
        args.get(index).and_then(|string_at_index| string_at_index.parse().ok()).unwrap_or(default)
    };
    match args.first().map(String::as_str) {
        // Grow memory 1 MiB at a time until `target` MiB, touching every page.
        Some("mem") => {
            let target = num(1, 100);
            let step_ms = num(2, 20);
            let mut hoard: Vec<Vec<u8>> = Vec::new();
            for mebibyte in 1..=target {
                hoard.push(vec![1u8; 1 << 20]);
                if mebibyte % 8 == 0 {
                    println!("allocated {mebibyte} MiB");
                }
                std::thread::sleep(Duration::from_millis(step_ms));
            }
            println!("holding {} MiB", hoard.len());
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        // Busy-loop on `threads` threads forever.
        Some("cpu") => {
            let threads = num(1, 1);
            println!("spinning on {threads} threads");
            let handles: Vec<_> = (0..threads)
                .map(|_| {
                    std::thread::spawn(|| {
                        let mut accumulator: u64 = 0;
                        loop {
                            accumulator = std::hint::black_box(accumulator.wrapping_mul(31).wrapping_add(7));
                        }
                    })
                })
                .collect();
            for handle in handles {
                let _ = handle.join();
            }
        }
        // Log a line, wait, then exit with `code`.
        Some("exit") => {
            let code = num(1, 1) as i32;
            println!("about to fail with code {code}");
            std::thread::sleep(Duration::from_millis(num(2, 500)));
            eprintln!("fatal: simulated failure");
            std::process::exit(code);
        }
        _ => {
            println!("sleeping");
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
    }
}
