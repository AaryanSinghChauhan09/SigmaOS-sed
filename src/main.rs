#![forbid(unsafe_code)]

//! sigmaos-sed — sed stream editor CLI.

use sigmaos_sed::{self as sed, SedError};
use std::env;
use std::fs;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: sigmaos-sed [OPTION]... script [input-file]...

  -n, --quiet, --silent   suppress automatic printing
  -E, -r, --regexp-extended  use extended regular expressions
      --posix             disable GNU extensions (accepted, no-op)
  -e script, --expression=script   add script
  -f file, --file=file           add script from file
  -i[SUFFIX], --in-place[=SUFFIX] edit files in place (atomic)
  -v, --version                  print version
  -h, --help                     this help

With no -e/-f, the first non-option argument is the script.
";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

struct Opts {
    quiet: bool,
    extended: bool,
    scripts: Vec<String>,
    files: Vec<String>,
    in_place: Option<Option<String>>,
}

fn parse_args() -> Result<Opts, String> {
    let mut o = Opts {
        quiet: false,
        extended: false,
        scripts: Vec::new(),
        files: Vec::new(),
        in_place: None,
    };
    let mut args = env::args().skip(1).peekable();
    let mut script_from_operand = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "-n" | "--quiet" | "--silent" => o.quiet = true,
            "-E" | "-r" | "--regexp-extended" => o.extended = true,
            "--posix" => {}
            "-e" => {
                o.scripts.push(args.next().ok_or("-e needs an argument")?);
            }
            s if s.starts_with("-e") && s.len() > 2 => o.scripts.push(s[2..].to_string()),
            "-f" => {
                let f = args.next().ok_or("-f needs an argument")?;
                let c = fs::read_to_string(&f).map_err(|e| format!("{f}: {e}"))?;
                o.scripts.push(c);
            }
            s if s.starts_with("-f") && s.len() > 2 => {
                let f = &s[2..];
                let c = fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
                o.scripts.push(c);
            }
            "-i" => o.in_place = Some(None),
            s if s.starts_with("--in-place=") => {
                o.in_place = Some(Some(s["--in-place=".len()..].to_string()));
            }
            "--in-place" => o.in_place = Some(None),
            s if s.starts_with("-i") && !s.starts_with("--") => {
                o.in_place = Some(Some(s[2..].to_string()));
            }
            "-v" | "--version" => {
                println!("sigmaos-sed 0.1.0");
                std::process::exit(0);
            }
            "-h" | "--help" => help(),
            "--" => {
                for rest in args.by_ref() {
                    if !script_from_operand && o.scripts.is_empty() {
                        o.scripts.push(rest);
                        script_from_operand = true;
                    } else {
                        o.files.push(rest);
                    }
                }
                break;
            }
            s if s.starts_with('-') && s.len() > 1 => return Err(format!("unknown option {s}")),
            s => {
                if !script_from_operand && o.scripts.is_empty() {
                    o.scripts.push(s.to_string());
                    script_from_operand = true;
                } else {
                    o.files.push(s.to_string());
                }
            }
        }
    }
    if o.scripts.is_empty() {
        return Err("no script given".into());
    }
    Ok(o)
}

fn run_script(
    script_src: &str,
    quiet: bool,
    extended: bool,
    inputs: &[String],
) -> Result<(), SedError> {
    let script = sed::Script::from_source(script_src, quiet, extended)?;
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    if inputs.is_empty() {
        let stdin = io::stdin();
        let mut r = BufReader::new(stdin.lock());
        sed::run(&script, &mut r, &mut out)?;
    } else {
        for f in inputs {
            let file = fs::File::open(f).map_err(|e| SedError::Io(format!("{f}: {e}")))?;
            let mut r = BufReader::new(file);
            sed::run(&script, &mut r, &mut out)?;
        }
    }
    out.flush().map_err(|e| SedError::Io(e.to_string()))
}

fn in_place(
    script_src: &str,
    quiet: bool,
    extended: bool,
    files: &[String],
    suffix: &Option<String>,
) -> Result<(), SedError> {
    for f in files {
        let path = PathBuf::from(f);
        let content = fs::read(f).map_err(|e| SedError::Io(format!("{f}: {e}")))?;
        let mut cursor = io::Cursor::new(content);
        let mut buf: Vec<u8> = Vec::new();
        {
            let script = sed::Script::from_source(script_src, quiet, extended)?;
            sed::run(&script, &mut cursor, &mut buf)?;
        }
        // atomic write: temp file in same dir + rename
        let tmp = path.with_extension(format!("sigmaos-sed-tmp-{}", std::process::id()));
        fs::write(&tmp, &buf).map_err(|e| SedError::Io(format!("{}: {e}", tmp.display())))?;
        if let Some(suf) = suffix {
            let bak = format!("{f}{suf}");
            let _ = fs::copy(f, &bak);
        }
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(SedError::Io(format!("{f}: {e}")));
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("sigmaos-sed: {e}");
            usage();
        }
    };
    // join multiple -e/-f scripts with newlines
    let script_src = opts.scripts.join("\n");
    let result = match &opts.in_place {
        Some(suf) => {
            if opts.files.is_empty() {
                eprintln!("sigmaos-sed: -i requires file arguments");
                return ExitCode::from(2);
            }
            in_place(&script_src, opts.quiet, opts.extended, &opts.files, suf)
        }
        None => run_script(&script_src, opts.quiet, opts.extended, &opts.files),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sigmaos-sed: {e}");
            ExitCode::FAILURE
        }
    }
}
