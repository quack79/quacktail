// SPDX-License-Identifier: GPL-3.0-only
//! genlog - generate and append synthetic QuackTail test logs.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::process;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flate2::write::GzEncoder;
use flate2::Compression;

const DEFAULT_LINES: u64 = 100_000;
const DEFAULT_RATE: u64 = 1_000;
const DEFAULT_DURATION: u64 = 60;
const DEFAULT_SEED: u64 = 0x51A7_E2C4_9B3D_7F01;
const GENERATE_BUF: usize = 1 << 20;
const CHUNK: usize = 64 * 1024;
const BASE_MILLIS: i64 = 1_797_510_896_789; // 2026-12-17 12:34:56.789 UTC

const HELP: &str = "\
genlog - generate and append synthetic test logs for QuackTail

USAGE:
    genlog gen <path> --lines N [--gzip] [--seed N]
    genlog gen <path> --size SIZE [--gzip] [--seed N]
    genlog append <path> [--rate N] [--duration SECS] [--seed N]
    genlog --help

COMMANDS:
    gen      Generate a new log file (overwrites an existing file).
             --lines N      Number of lines to write (default 100000).
             --size SIZE    Stop once at least SIZE uncompressed bytes were generated.
                            Units: B, KB, MB, GB, TB (decimal, 1KB = 1000 bytes),
                            e.g. --size 1048576, --size 1.5MB, --size 1GB.
             --gzip         Compress the output with gzip (adds .gz to path if missing).
             --seed N       Seed for the deterministic generator (default fixed).
             If neither --lines nor --size is given, --lines 100000 is used.

    append   Append realistic log lines in real time; creates the file if missing.
             --rate N       Target lines per second (default 1000).
             --duration S   Seconds to run; 0 runs forever until killed (default 60).
             --seed N       PRNG seed (default time-based).

Line format:
    YYYY-MM-DD HH:MM:SS.mmm [INFO ] logger.name - message
Levels are mixed roughly 85% INFO, 10% WARN, 5% ERROR with messages of varied length.

EXAMPLES:
    genlog gen /tmp/quacktail.log --lines 2000
    genlog gen /tmp/big.log --size 1GB
    genlog gen /tmp/big.log.gz --size 500MB --gzip
    genlog append /tmp/quacktail.log --rate 200 --duration 30
    genlog append /tmp/quacktail.log --rate 5000 --duration 0

Flags may appear in any order after the subcommand (--flag value or --flag=value).
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return;
    }
    if args.is_empty() {
        eprintln!("error: missing subcommand\n\n{HELP}");
        process::exit(2);
    }
    let cmd = match parse_command(&args) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("error: {err}\n\nRun 'genlog --help' for usage.");
            process::exit(2);
        }
    };
    let result = match cmd {
        Cmd::Gen(gen) => run_gen(gen),
        Cmd::Append(append) => run_append(append),
    };
    if let Err(err) = result {
        eprintln!("error: {err}");
        process::exit(1);
    }
}

enum Cmd {
    Gen(GenArgs),
    Append(AppendArgs),
}

struct GenArgs {
    path: String,
    lines: Option<u64>,
    bytes: Option<u64>,
    gzip: bool,
    seed: u64,
}

struct AppendArgs {
    path: String,
    rate: u64,
    duration: u64,
    seed: Option<u64>,
}

fn parse_command(args: &[String]) -> Result<Cmd, String> {
    match args[0].as_str() {
        "gen" => parse_gen(&args[1..]).map(Cmd::Gen),
        "append" => parse_append(&args[1..]).map(Cmd::Append),
        other => Err(format!("unknown subcommand '{other}'")),
    }
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    if arg.starts_with("--") {
        if let Some((name, value)) = arg.split_once('=') {
            return (name, Some(value));
        }
    }
    (arg, None)
}

fn flag_value(
    args: &[String],
    index: &mut usize,
    inline: Option<&str>,
    flag: &str,
) -> Result<String, String> {
    if let Some(value) = inline {
        return Ok(value.to_string());
    }
    if *index + 1 >= args.len() {
        return Err(format!("option '{flag}' requires a value"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

fn parse_u64_flag(flag: &str, value: &str) -> Result<u64, String> {
    value
        .parse::<u64>()
        .map_err(|_| format!("option '{flag}' expects a non-negative integer, got '{value}'"))
}

fn parse_positive_u64_flag(flag: &str, value: &str) -> Result<u64, String> {
    let n = parse_u64_flag(flag, value)?;
    if n == 0 {
        return Err(format!("option '{flag}' must be greater than zero"));
    }
    Ok(n)
}

fn parse_size(s: &str) -> Result<u64, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err("size must not be empty".to_string());
    }
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let (num, unit) = trimmed.split_at(split);
    if num.is_empty() {
        return Err(format!("invalid size '{s}'"));
    }
    let unit = unit.trim().to_ascii_uppercase();
    let mult: u64 = match unit.as_str() {
        "" | "B" | "BYTES" => 1,
        "K" | "KB" => 1_000,
        "M" | "MB" => 1_000_000,
        "G" | "GB" => 1_000_000_000,
        "T" | "TB" => 1_000_000_000_000,
        _ => {
            return Err(format!(
                "invalid size unit '{unit}' in '{s}' (use B, KB, MB, GB or TB)"
            ))
        }
    };
    let value = if num.contains('.') {
        let f: f64 = num.parse().map_err(|_| format!("invalid size '{s}'"))?;
        if !f.is_finite() || f < 0.0 {
            return Err(format!("invalid size '{s}'"));
        }
        let scaled = (f * mult as f64).round();
        if scaled > u64::MAX as f64 {
            return Err(format!("size '{s}' is too large"));
        }
        scaled as u64
    } else {
        num.parse::<u64>()
            .map_err(|_| format!("invalid size '{s}'"))?
            .checked_mul(mult)
            .ok_or_else(|| format!("size '{s}' is too large"))?
    };
    if value == 0 {
        return Err("size must be greater than zero".to_string());
    }
    Ok(value)
}

fn parse_gen(args: &[String]) -> Result<GenArgs, String> {
    let mut path: Option<String> = None;
    let mut lines: Option<u64> = None;
    let mut bytes: Option<u64> = None;
    let mut gzip = false;
    let mut seed: Option<u64> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let (name, inline) = split_flag(arg);
        match name {
            "--lines" => {
                let v = flag_value(args, &mut i, inline, "--lines")?;
                let n = parse_positive_u64_flag("--lines", &v)?;
                if lines.replace(n).is_some() {
                    return Err("option '--lines' specified more than once".to_string());
                }
            }
            "--size" => {
                let v = flag_value(args, &mut i, inline, "--size")?;
                let n = parse_size(&v)?;
                if bytes.replace(n).is_some() {
                    return Err("option '--size' specified more than once".to_string());
                }
            }
            "--gzip" => {
                if inline.is_some() {
                    return Err("option '--gzip' does not take a value".to_string());
                }
                gzip = true;
            }
            "--seed" => {
                let v = flag_value(args, &mut i, inline, "--seed")?;
                let n = parse_u64_flag("--seed", &v)?;
                if seed.replace(n).is_some() {
                    return Err("option '--seed' specified more than once".to_string());
                }
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown option '{arg}' for 'gen'"));
            }
            _ => {
                if path.is_some() {
                    return Err(format!("unexpected argument '{arg}'"));
                }
                path = Some(arg.to_string());
            }
        }
        i += 1;
    }
    let path = path.ok_or_else(|| "missing <path> for 'gen'".to_string())?;
    if lines.is_some() && bytes.is_some() {
        return Err("specify only one of '--lines' or '--size'".to_string());
    }
    if lines.is_none() && bytes.is_none() {
        lines = Some(DEFAULT_LINES);
    }
    Ok(GenArgs {
        path,
        lines,
        bytes,
        gzip,
        seed: seed.unwrap_or(DEFAULT_SEED),
    })
}

fn parse_append(args: &[String]) -> Result<AppendArgs, String> {
    let mut path: Option<String> = None;
    let mut rate: Option<u64> = None;
    let mut duration: Option<u64> = None;
    let mut seed: Option<u64> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let (name, inline) = split_flag(arg);
        match name {
            "--rate" => {
                let v = flag_value(args, &mut i, inline, "--rate")?;
                let n = parse_positive_u64_flag("--rate", &v)?;
                if rate.replace(n).is_some() {
                    return Err("option '--rate' specified more than once".to_string());
                }
            }
            "--duration" => {
                let v = flag_value(args, &mut i, inline, "--duration")?;
                let n = parse_u64_flag("--duration", &v)?;
                if duration.replace(n).is_some() {
                    return Err("option '--duration' specified more than once".to_string());
                }
            }
            "--seed" => {
                let v = flag_value(args, &mut i, inline, "--seed")?;
                let n = parse_u64_flag("--seed", &v)?;
                if seed.replace(n).is_some() {
                    return Err("option '--seed' specified more than once".to_string());
                }
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown option '{arg}' for 'append'"));
            }
            _ => {
                if path.is_some() {
                    return Err(format!("unexpected argument '{arg}'"));
                }
                path = Some(arg.to_string());
            }
        }
        i += 1;
    }
    let path = path.ok_or_else(|| "missing <path> for 'append'".to_string())?;
    Ok(AppendArgs {
        path,
        rate: rate.unwrap_or(DEFAULT_RATE),
        duration: duration.unwrap_or(DEFAULT_DURATION),
        seed,
    })
}

struct GenSpec {
    lines: Option<u64>,
    bytes: Option<u64>,
    seed: u64,
}

struct GenStats {
    lines: u64,
    bytes: u64,
}

fn run_gen(args: GenArgs) -> Result<(), String> {
    let mut out_path = args.path.clone();
    if args.gzip && !out_path.to_ascii_lowercase().ends_with(".gz") {
        out_path.push_str(".gz");
    }
    let file =
        File::create(&out_path).map_err(|e| format!("failed to create '{out_path}': {e}"))?;
    let started = Instant::now();
    let spec = GenSpec {
        lines: args.lines,
        bytes: args.bytes,
        seed: args.seed,
    };
    let stats = if args.gzip {
        let mut encoder = GzEncoder::new(
            BufWriter::with_capacity(GENERATE_BUF, file),
            Compression::fast(),
        );
        let stats = generate(&mut encoder, spec)
            .map_err(|e| format!("failed writing '{out_path}': {e}"))?;
        let mut bw = encoder
            .finish()
            .map_err(|e| format!("failed finishing gzip '{out_path}': {e}"))?;
        bw.flush()
            .map_err(|e| format!("failed flushing '{out_path}': {e}"))?;
        drop(bw);
        stats
    } else {
        let mut bw = BufWriter::with_capacity(GENERATE_BUF, file);
        let stats =
            generate(&mut bw, spec).map_err(|e| format!("failed writing '{out_path}': {e}"))?;
        bw.flush()
            .map_err(|e| format!("failed flushing '{out_path}': {e}"))?;
        drop(bw);
        stats
    };
    let elapsed = started.elapsed();
    let secs = elapsed.as_secs_f64();
    let mb_per_sec = stats.bytes as f64 / secs.max(1e-9) / 1_000_000.0;
    let avg = stats.bytes as f64 / stats.lines.max(1) as f64;
    print!(
        "wrote {} lines, {} bytes in {:.3}s ({:.1} MB/s, {:.1} bytes/line) -> {}",
        stats.lines, stats.bytes, secs, mb_per_sec, avg, out_path
    );
    if args.gzip {
        let compressed = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
        print!(" (gzip file: {compressed} bytes)");
    }
    println!();
    Ok(())
}

fn generate<W: Write>(out: &mut W, spec: GenSpec) -> io::Result<GenStats> {
    let mut rng = Rng::new(spec.seed);
    let mut line = Vec::with_capacity(512);
    let mut lines = 0u64;
    let mut bytes = 0u64;
    let mut millis = BASE_MILLIS;
    loop {
        if let Some(max) = spec.lines {
            if lines >= max {
                break;
            }
        }
        if let Some(max) = spec.bytes {
            if bytes >= max {
                break;
            }
        }
        millis += (rng.below(4) + 1) as i64;
        let before = line.len();
        write_line(&mut line, &mut rng, millis);
        lines += 1;
        bytes += (line.len() - before) as u64;
        if line.len() >= CHUNK {
            out.write_all(&line)?;
            line.clear();
        }
    }
    if !line.is_empty() {
        out.write_all(&line)?;
    }
    out.flush()?;
    Ok(GenStats { lines, bytes })
}

fn run_append(args: AppendArgs) -> Result<(), String> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&args.path)
        .map_err(|e| format!("failed to open '{}': {e}", args.path))?;
    let seed = args.seed.unwrap_or_else(time_seed);
    let mut rng = Rng::new(seed);
    let mut out = BufWriter::with_capacity(64 * 1024, file);
    let batch = (args.rate / 20).clamp(1, 200);
    let duration = Duration::from_secs(args.duration);
    let max_lines = if args.duration == 0 {
        None
    } else {
        Some(args.rate.saturating_mul(args.duration))
    };
    let start = Instant::now();
    let mut line = Vec::with_capacity(256);
    let mut written = 0u64;
    if args.duration == 0 {
        println!(
            "appending {} lines/s to {} forever (seed={seed}, flush batch={batch}); press Ctrl+C to stop",
            args.rate, args.path
        );
    } else {
        println!(
            "appending {} lines/s to {} for {}s (seed={seed}, flush batch={batch})",
            args.rate, args.path, args.duration
        );
    }
    loop {
        let batch_count = match max_lines {
            Some(max) => {
                if written >= max {
                    break;
                }
                batch.min(max - written)
            }
            None => batch,
        };
        for _ in 0..batch_count {
            line.clear();
            write_line(&mut line, &mut rng, now_millis());
            out.write_all(&line)
                .map_err(|e| format!("failed writing '{}': {e}", args.path))?;
        }
        out.flush()
            .map_err(|e| format!("failed flushing '{}': {e}", args.path))?;
        written += batch_count;
        let target = Duration::from_secs_f64(written as f64 / args.rate as f64);
        let elapsed = start.elapsed();
        if target > elapsed {
            std::thread::sleep(target - elapsed);
        }
        if args.duration > 0 && start.elapsed() >= duration {
            break;
        }
    }
    let elapsed = start.elapsed();
    if args.duration > 0 {
        let secs = elapsed.as_secs_f64().max(1e-9);
        println!(
            "appended {written} lines to {} in {:.2}s ({:.0} lines/s)",
            args.path,
            elapsed.as_secs_f64(),
            written as f64 / secs
        );
    }
    Ok(())
}

fn time_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(DEFAULT_SEED);
    nanos ^ 0xA5A5_5A5A_C3C3_3C3C
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        // Mix the seed so small/sequential seeds still produce good streams.
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Self {
            state: if z == 0 { 1 } else { z },
        }
    }

    #[inline]
    fn next(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    #[inline]
    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

#[derive(Clone, Copy)]
enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn prefix(self) -> &'static [u8] {
        match self {
            Level::Info => b"[INFO ] ",
            Level::Warn => b"[WARN ] ",
            Level::Error => b"[ERROR] ",
        }
    }

    fn messages(self) -> &'static [&'static str] {
        match self {
            Level::Info => INFO_MESSAGES,
            Level::Warn => WARN_MESSAGES,
            Level::Error => ERROR_MESSAGES,
        }
    }
}

const LOGGERS: &[&str] = &[
    "app.server",
    "app.db",
    "app.auth",
    "app.http",
    "app.worker",
    "app.cache",
    "app.scheduler",
    "quacktail.tail",
    "audit.trail",
    "net.client",
    "storage.rotator",
    "ui.render",
];

const INFO_MESSAGES: &[&str] = &[
    // Short messages.
    "service started",
    "heartbeat ok",
    "cache miss key=user:4821",
    "worker 7 idle",
    "flush complete rows=128",
    "configuration reloaded",
    "connection closed cleanly",
    "session 8f3a9c opened",
    "checkpoint written at 1048576",
    "listening on 0.0.0.0:8080",
    "request completed ok id=7731",
    "startup complete in 412ms",
    "queue drained (0 pending)",
    "cache warmed 512 entries",
    // Medium messages.
    "GET /api/v1/items/4821 200 12ms client=10.0.4.17",
    "processed job 91244 queue=emails duration=38ms retries=0",
    "loaded config /etc/quacktail/app.toml entries=42 size=1834 bytes",
    "listening on 0.0.0.0:8080 tls=false workers=8 pid=42117",
    "health check ok service=engine uptime=38121s queue_depth=3",
    "tail position saved /var/lib/quacktail/positions.json offset=1048576",
    "opened file /var/log/quacktail/app.log encoding=utf-8 size=10485760 bytes",
    "POST /api/v2/orders/7731/items 201 38ms client=10.0.4.22 bytes=512",
    "worker 3 claimed job 91244 queue=emails attempts=1 priority=normal",
    "flushed 128 rows to /var/lib/quacktail/events.db in 14ms",
    "metrics exported service=api requests=142 mode=batch interval=10s",
    "reconnected to upstream http://10.0.4.22:8080 attempt=2 backoff=250ms",
    "rotated log file /var/log/quacktail/app.log -> app-20261217.log.1",
    "user alice@example.com logged in from 10.0.4.17 (session 8f3a9c)",
    // Long messages.
    "request completed method=GET path=/api/v2/orders/7731/items?include=details&limit=100 status=200 duration=142ms bytes=18342 client=10.0.4.17 user=alice@example.com",
    "background compaction finished collection=events segments_before=24 segments_after=4 reclaimed_bytes=734003200 duration=2841ms",
    "synchronized tail state files=18 buffered_lines=4096 committed_offset=104857600 skipped_bytes=0 elapsed=96ms target=10.0.4.31",
    "scheduled maintenance window opened tasks=[vacuum, reindex, prune-archives] retention_days=30 disk_free_gb=43.1 node=node-3",
    "http request finished GET /assets/js/dashboard.4f2a9c1e.js 200 4ms cache=HIT bytes=184320 client=10.0.4.17 ua=\"Mozilla/5.0\"",
    "published 256 events to topic=audit.events partition=3 offset=98211 compressed_bytes=48210 original_bytes=196608 duration=31ms",
];

const WARN_MESSAGES: &[&str] = &[
    "retry 3/5 for upstream http://10.0.4.22:8080/health after timeout 2000ms",
    "connection pool at 82% capacity (41/50 active)",
    "slow query took 1428ms rows=31845 sql=\"SELECT id, name FROM audit_events WHERE shard = 17 ORDER BY created_at DESC LIMIT 500\"",
    "disk usage 86% on /var/lib/quacktail (43.1 GB free of 50 GB)",
    "clock skew 245ms between node-3 and node-1",
    "dropped 12 malformed lines from /var/log/quacktail/broken.log",
    "queue depth 10000 exceeds soft limit 8000; backpressure enabled",
    "encoding fallback: invalid utf-8 byte at offset 1842 in /var/log/app.log",
    "request took 512ms (> 500ms threshold) path=/api/v2/reports status=200",
    "token for user bob@example.com expires in 300s",
    "slow flush to /var/lib/quacktail/state.json: 420ms for 182 KiB",
    "retrying DNS lookup for db.internal (attempt 2, 250ms timeout)",
    "watcher queue backlog 512 events; coalescing disabled for /var/log",
    "file /var/log/quacktail/app.log grew faster than expected (12.4 MB/s)",
    "worker 7 stalled for 3105ms waiting on lock 'index-writer'",
];

const ERROR_MESSAGES: &[&str] = &[
    "unhandled exception: NullReferenceException at OrderService.ProcessAsync (OrderService.cs:line 214)",
    "failed to write /var/lib/quacktail/state.json: permission denied",
    "health check failed status=500 endpoint=/internal/health retry_in=5000ms",
    "upstream request failed url=http://10.0.4.22:8080/api/v2/orders status=503 error=\"connection reset by peer\" attempt=3/5",
    "auth failed user=bob@example.com reason=invalid_token remote=10.0.4.31",
    "panic recovered in worker 7: index out of bounds: the len is 12 but the index is 17",
    "database error: timeout acquiring connection from pool (50/50 in use)",
    "failed to parse config /etc/quacktail/app.toml line 42: expected '=' but found ':'",
    "tail error: file /var/log/quacktail/app.log was replaced and could not be reopened",
    "job 91244 failed after 5 attempts: upstream returned HTTP 503 (queue=emails)",
    "write error: no space left on device (/var/lib/quacktail/events.db)",
];

#[inline]
fn write_line(line: &mut Vec<u8>, rng: &mut Rng, millis: i64) {
    push_timestamp(line, millis);
    let level = match rng.below(100) {
        0..=4 => Level::Error,
        5..=14 => Level::Warn,
        _ => Level::Info,
    };
    line.extend_from_slice(level.prefix());
    let loggers = LOGGERS;
    line.extend_from_slice(loggers[rng.below(loggers.len() as u64) as usize].as_bytes());
    line.extend_from_slice(b" - ");
    let messages = level.messages();
    line.extend_from_slice(messages[rng.below(messages.len() as u64) as usize].as_bytes());
    line.push(b'\n');
}

fn push_timestamp(buf: &mut Vec<u8>, millis: i64) {
    let days = millis.div_euclid(86_400_000);
    let day_ms = millis.rem_euclid(86_400_000) as u32;
    let (year, month, day) = civil_from_days(days);
    push_4(buf, year as u32);
    buf.push(b'-');
    push_2(buf, month);
    buf.push(b'-');
    push_2(buf, day);
    buf.push(b' ');
    let secs = day_ms / 1_000;
    push_2(buf, secs / 3_600);
    buf.push(b':');
    push_2(buf, (secs / 60) % 60);
    buf.push(b':');
    push_2(buf, secs % 60);
    buf.push(b'.');
    push_3(buf, day_ms % 1_000);
    buf.push(b' ');
}

/// Converts days since 1970-01-01 to a proleptic Gregorian (year, month, day).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}

/// Converts a proleptic Gregorian date to days since 1970-01-01.
#[cfg(test)]
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = (year - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[inline]
fn push_2(buf: &mut Vec<u8>, value: u32) {
    buf.push(b'0' + (value / 10) as u8);
    buf.push(b'0' + (value % 10) as u8);
}

#[inline]
fn push_3(buf: &mut Vec<u8>, value: u32) {
    buf.push(b'0' + (value / 100) as u8);
    buf.push(b'0' + ((value / 10) % 10) as u8);
    buf.push(b'0' + (value % 10) as u8);
}

#[inline]
fn push_4(buf: &mut Vec<u8>, value: u32) {
    push_2(buf, (value / 100) % 100);
    push_2(buf, value % 100);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_roundtrip_base_date() {
        let days = days_from_civil(2026, 12, 17);
        assert_eq!(civil_from_days(days), (2026, 12, 17));
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(civil_from_days(days_from_civil(2000, 1, 1)), (2000, 1, 1));
        assert_eq!(
            civil_from_days(days_from_civil(1999, 12, 31)),
            (1999, 12, 31)
        );
    }

    #[test]
    fn base_timestamp_matches_epoch() {
        assert_eq!(BASE_MILLIS, 1_797_510_896_789);
        assert_eq!(
            BASE_MILLIS.div_euclid(1000),
            days_from_civil(2026, 12, 17) * 86_400 + 45_296
        );
        let mut buf = Vec::new();
        push_timestamp(&mut buf, BASE_MILLIS);
        assert_eq!(String::from_utf8(buf).unwrap(), "2026-12-17 12:34:56.789 ");
    }

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("1048576").unwrap(), 1_048_576);
        assert_eq!(parse_size("1KB").unwrap(), 1_000);
        assert_eq!(parse_size("1.5MB").unwrap(), 1_500_000);
        assert_eq!(parse_size("1GB").unwrap(), 1_000_000_000);
        assert_eq!(parse_size("2 gb").unwrap(), 2_000_000_000);
        assert!(parse_size("0").is_err());
        assert!(parse_size("1XB").is_err());
        assert!(parse_size("-5").is_err());
        assert!(parse_size("").is_err());
    }

    #[test]
    fn generated_lines_average_about_100_bytes() {
        let spec = GenSpec {
            lines: Some(10_000),
            bytes: None,
            seed: DEFAULT_SEED,
        };
        let mut out = Vec::new();
        let stats = generate(&mut out, spec).unwrap();
        assert_eq!(stats.lines, 10_000);
        assert_eq!(stats.bytes, out.len() as u64);
        let avg = stats.bytes as f64 / stats.lines as f64;
        assert!((85.0..=120.0).contains(&avg), "avg line length {avg}");
        let mut info = 0usize;
        let mut warn = 0usize;
        let mut error = 0usize;
        for line in out.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            let text = std::str::from_utf8(line).unwrap();
            assert!(text.starts_with("2026-"), "timestamp prefix: {text}");
            let level = &text[24..31];
            match level {
                "[INFO ]" => info += 1,
                "[WARN ]" => warn += 1,
                "[ERROR]" => error += 1,
                other => panic!("unexpected level {other:?} in {text}"),
            }
        }
        assert!(error > 400 && error < 650, "error count {error}");
        assert!(warn > 850 && warn < 1150, "warn count {warn}");
        assert!(info > 8300 && info < 8650, "info count {info}");
    }

    #[test]
    fn deterministic_and_stops_at_size() {
        let make = |seed| {
            let mut out = Vec::new();
            let stats = generate(
                &mut out,
                GenSpec {
                    lines: Some(100),
                    bytes: None,
                    seed,
                },
            )
            .unwrap();
            (stats.lines, stats.bytes, out)
        };
        let a = make(7);
        let b = make(7);
        assert_eq!(a.2, b.2);
        let mut out = Vec::new();
        let stats = generate(
            &mut out,
            GenSpec {
                lines: None,
                bytes: Some(5_000),
                seed: 7,
            },
        )
        .unwrap();
        assert!(stats.bytes >= 5_000);
        assert!(stats.bytes < 5_500);
        assert_eq!(stats.bytes, out.len() as u64);
    }

    #[test]
    fn parses_args_in_any_order() {
        let args: Vec<String> = ["--gzip", "--lines", "250", "/tmp/a.log", "--seed=9"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let gen = parse_gen(&args).unwrap();
        assert_eq!(gen.path, "/tmp/a.log");
        assert_eq!(gen.lines, Some(250));
        assert_eq!(gen.bytes, None);
        assert!(gen.gzip);
        assert_eq!(gen.seed, 9);

        let args: Vec<String> = ["--duration", "0", "/tmp/a.log", "--rate=200"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let append = parse_append(&args).unwrap();
        assert_eq!(append.duration, 0);
        assert_eq!(append.rate, 200);
        assert!(append.seed.is_none());
    }
}
