//! `liminal-run [--map FILE] -- program args...`: runs a utility as a POSIX signal node on liminal-net
//! (docs/SIGNALS.md "Wrappers"). It ends with the utility's exit code, or 128+N when signal N ended it.

use liminal_net::Signals;
use liminal_net::wrap::{self, SignalMap, Wrapper};

fn usage() -> ! {
    eprintln!("usage: liminal-run [--map FILE] -- program [args...]");
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut map = SignalMap::default();
    let mut command = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--map" => {
                let path = args.next().unwrap_or_else(|| usage());
                let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
                    eprintln!("liminal-run: {path}: {e}");
                    std::process::exit(2)
                });
                map = SignalMap::parse(&text).unwrap_or_else(|e| {
                    eprintln!("liminal-run: {path}: {e}");
                    std::process::exit(2)
                });
            }
            "--" => {
                command.extend(args.by_ref());
            }
            "-h" | "--help" => usage(),
            _ => {
                command.push(a);
                command.extend(args.by_ref());
            }
        }
    }
    let Some((program, rest)) = command.split_first() else {
        usage()
    };
    let fail = |what: &str, e: std::io::Error| -> ! {
        eprintln!("liminal-run: {what}: {e}");
        std::process::exit(127)
    };
    let signals = Signals::from_env().unwrap_or_else(|e| fail("signals", e));
    let child = wrap::spawn(program, rest, &map).unwrap_or_else(|e| fail(program, e));
    let wrapper = Wrapper::new(&signals, child, map).unwrap_or_else(|e| fail("register", e));
    let done = wrapper.run().unwrap_or_else(|e| fail("wait", e));
    for d in done
        .log
        .iter()
        .filter(|d| d.result.is_err() || d.action == wrap::Action::Ignore)
    {
        eprintln!(
            "liminal-run: {} -> {:?}: {}",
            d.signal,
            d.action,
            d.result.as_ref().err().map_or("ignored", |e| e)
        );
    }
    std::process::exit(wrap::exit_code(done.exit));
}
