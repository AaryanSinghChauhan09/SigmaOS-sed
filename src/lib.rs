//! sed — stream editor core.
//!
//! Implements a practical subset of sed: BRE (default) and ERE (`-E`)
//! regular expressions, `s///` with `g/p/w/i/I/<n>` flags, line
//! addressing (`N`, `$`, `/re/`, `addr1,addr2`, `first~step`), commands
//! `d D p P n N q Q y a i c r w h H g G x : b t { } =`, `-n`, `-e`,
//! `-f`, and in-place editing via atomic rename in the CLI.

#![forbid(unsafe_code)]

use regex::Regex;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, Write};

#[derive(Debug)]
pub enum SedError {
    Parse(String),
    Io(String),
}

impl std::fmt::Display for SedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SedError::Parse(m) | SedError::Io(m) => write!(f, "{m}"),
        }
    }
}
impl std::error::Error for SedError {}

// ---------- regex translation ----------

/// Translate GNU sed BRE to an ERE pattern for the `regex` crate.
/// Expands `\t \n \r`, `\`` / `\'` anchors, and `\( \) \{ \} \+ \? \|`.
pub fn bre_to_ere(pattern: &str) -> String {
    let b = pattern.as_bytes();
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if c == '\\' && i + 1 < b.len() {
            let n = b[i + 1] as char;
            match n {
                '(' | ')' | '{' | '}' | '+' | '?' | '|' => {
                    out.push(n);
                    i += 2;
                }
                't' => {
                    out.push('\t');
                    i += 2;
                }
                'n' => {
                    out.push('\n');
                    i += 2;
                }
                'r' => {
                    out.push('\r');
                    i += 2;
                }
                '`' => {
                    out.push_str("\\A");
                    i += 2;
                }
                '\'' => {
                    out.push_str("\\z");
                    i += 2;
                }
                other => {
                    out.push('\\');
                    out.push(other);
                    i += 2;
                }
            }
        } else {
            match c {
                '(' | ')' | '+' | '?' | '|' | '{' | '}' => {
                    out.push('\\');
                    out.push(c);
                }
                _ => out.push(c),
            }
            i += 1;
        }
    }
    out
}

/// Expand `\t \n \r` escapes the `regex` crate does not grok.
pub fn ere_escapes(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn compile_regex(pattern: &str, extended: bool, ignore_case: bool) -> Result<Regex, SedError> {
    let ere = if extended {
        ere_escapes(pattern)
    } else {
        bre_to_ere(pattern)
    };
    regex::RegexBuilder::new(&ere)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|e| SedError::Parse(format!("bad regex /{pattern}/: {e}")))
}

// ---------- script model ----------

#[derive(Debug, Clone)]
pub enum Addr {
    Any,
    Line(u64),
    Last,
    Regex(String, bool),
    Step { first: u64, step: u64 },
    Range { a: Box<Addr>, b: Box<Addr> },
}

#[derive(Debug, Clone, Default)]
pub struct SubstFlags {
    pub global: bool,
    pub print: bool,
    pub write: String,
    pub ignore_case: bool,
    pub nth: usize,
}

#[derive(Debug, Clone)]
pub enum Cmd {
    Substitute {
        re: String,
        repl: String,
        ext: bool,
        flags: SubstFlags,
    },
    Delete,
    DeleteFirst,
    Print,
    PrintFirst,
    Next,
    AppendNext,
    Quit(bool), // true = Q (no print)
    Translit {
        from: String,
        to: String,
    },
    AppendText(String),
    InsertText(String),
    ChangeText(String),
    ReadFile(String),
    WriteFile(String),
    HoldCopy,      // h: pattern -> hold
    HoldAppend,    // H: pattern appended to hold
    PatternCopy,   // g: hold -> pattern
    PatternAppend, // G: hold appended to pattern
    Exchange,      // x
    Label(String),
    Branch(String),
    TestBranch(String),
    LineNum,
    Noop,
    Block(Vec<Cmd>),
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub addr: Addr,
    pub negated: bool,
    pub cmds: Vec<Cmd>,
}

/// Flattened executable step: one address + one command.
#[derive(Debug, Clone)]
pub struct Step {
    pub addr: Option<Addr>,
    pub negated: bool,
    pub cmd: Cmd,
}

pub struct Script {
    pub steps: Vec<Step>,
    pub quiet: bool,
    pub extended: bool,
}

// ---------- parser ----------

struct P<'a> {
    src: &'a [u8],
    pos: usize,
    extended_hint: bool,
}

impl<'a> P<'a> {
    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }
    fn bump(&mut self) -> Option<u8> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }
    fn skip_blanks(&mut self) {
        while matches!(self.peek(), Some(b' ') | Some(b'\t')) {
            self.pos += 1;
        }
    }
    fn skip_seps(&mut self) {
        loop {
            match self.peek() {
                Some(b';') | Some(b'\n') => {
                    self.pos += 1;
                }
                Some(b'#') => {
                    while !matches!(self.peek(), None | Some(b'\n')) {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
        self.skip_blanks();
    }
    fn eat(&mut self, c: u8) -> Result<(), SedError> {
        if self.peek() == Some(c) {
            self.pos += 1;
            Ok(())
        } else {
            Err(SedError::Parse(format!(
                "expected '{}' near offset {}",
                c as char, self.pos
            )))
        }
    }
    fn read_delim(&mut self, delim: u8) -> Result<String, SedError> {
        let mut out = String::new();
        let mut in_class = false;
        while let Some(c) = self.bump() {
            if c == b'\\' {
                if let Some(n) = self.bump() {
                    out.push('\\');
                    out.push(n as char);
                }
            } else if c == b'[' {
                in_class = true;
                out.push('[');
            } else if c == b']' && in_class {
                in_class = false;
                out.push(']');
            } else if c == delim && !in_class {
                return Ok(out);
            } else if c == b'\n' {
                return Err(SedError::Parse("unterminated delimited string".into()));
            } else {
                out.push(c as char);
            }
        }
        Err(SedError::Parse("unterminated delimited string".into()))
    }
    fn read_text(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c == b'\n' {
                break;
            }
            if c == b'\\' && self.src.get(self.pos + 1) == Some(&b'n') {
                out.push('\n');
                self.pos += 2;
                continue;
            }
            out.push(c as char);
            self.pos += 1;
        }
        while self.peek() == Some(b'\n') {
            self.pos += 1;
        }
        if out.starts_with(' ') {
            out.remove(0);
        }
        out
    }
    fn read_num(&mut self) -> Result<u64, SedError> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        std::str::from_utf8(&self.src[start..self.pos])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| SedError::Parse("bad number".into()))
    }
    fn read_num_opt(&mut self) -> Option<u64> {
        self.skip_blanks();
        let save = self.pos;
        match self.read_num() {
            Ok(n) => Some(n),
            Err(_) => {
                self.pos = save;
                None
            }
        }
    }
    fn read_filename(&mut self) -> Result<String, SedError> {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c == b'\n' || c == b';' {
                break;
            }
            out.push(c as char);
            self.pos += 1;
        }
        while self.peek() == Some(b'\n') {
            self.pos += 1;
        }
        Ok(out.trim_end().to_string())
    }

    fn parse_addr(&mut self) -> Result<Option<Addr>, SedError> {
        self.skip_blanks();
        let a = match self.peek() {
            None => return Ok(None),
            Some(b'$') => {
                self.pos += 1;
                Addr::Last
            }
            Some(b'/') => {
                self.pos += 1;
                let pat = self.read_delim(b'/')?;
                let icase = matches!(self.peek(), Some(b'I'));
                if icase {
                    self.pos += 1;
                }
                Addr::Regex(pat, icase)
            }
            Some(b'0'..=b'9') => {
                let n = self.read_num()?;
                if self.peek() == Some(b'~') {
                    self.pos += 1;
                    let step = self.read_num()?.max(1);
                    Addr::Step { first: n, step }
                } else {
                    Addr::Line(n)
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(a))
    }

    fn parse_rules(&mut self) -> Result<Vec<Rule>, SedError> {
        let mut rules = Vec::new();
        self.skip_seps();
        while self.peek().is_some() {
            let addr1 = self.parse_addr()?;
            self.skip_blanks();
            let mut addr = addr1.clone();
            let mut negated = false;
            if self.peek() == Some(b',') {
                self.pos += 1;
                self.skip_blanks();
                let a2 = self.parse_addr()?;
                addr = Some(match (addr1, a2) {
                    (Some(a), Some(b)) => Addr::Range {
                        a: Box::new(a),
                        b: Box::new(b),
                    },
                    (Some(a), None) => a,
                    (None, Some(b)) => b,
                    (None, None) => Addr::Any,
                });
            }
            if self.peek() == Some(b'!') {
                self.pos += 1;
                negated = true;
            }
            self.skip_blanks();
            // GNU sed: one command per address; {} groups share the address.
            let cmd = self.parse_cmd()?;
            rules.push(Rule {
                addr: addr.unwrap_or(Addr::Any),
                negated,
                cmds: vec![cmd],
            });
            self.skip_seps();
        }
        Ok(rules)
    }

    fn parse_cmd_list(&mut self) -> Result<Vec<Cmd>, SedError> {
        let mut cmds = Vec::new();
        loop {
            self.skip_blanks();
            match self.peek() {
                None | Some(b';') | Some(b'\n') | Some(b'}') | Some(b'#') => break,
                _ => cmds.push(self.parse_cmd()?),
            }
            if matches!(self.peek(), Some(b';') | Some(b'\n')) {
                self.pos += 1;
                self.skip_blanks();
                if matches!(self.peek(), Some(b'}') | None) {
                    break;
                }
            } else {
                break;
            }
        }
        Ok(cmds)
    }

    fn parse_cmd(&mut self) -> Result<Cmd, SedError> {
        self.skip_blanks();
        let c = self
            .bump()
            .ok_or_else(|| SedError::Parse("empty command".into()))?;
        match c {
            b's' => {
                self.skip_blanks();
                let delim = self
                    .bump()
                    .ok_or_else(|| SedError::Parse("s: missing delimiter".into()))?;
                let re = self.read_delim(delim)?;
                let repl = self.read_delim(delim)?;
                let mut flags = SubstFlags::default();
                loop {
                    match self.peek() {
                        Some(b'g') => {
                            flags.global = true;
                            self.pos += 1;
                        }
                        Some(b'p') => {
                            flags.print = true;
                            self.pos += 1;
                        }
                        Some(b'i') | Some(b'I') => {
                            flags.ignore_case = true;
                            self.pos += 1;
                        }
                        Some(b'w') => {
                            self.pos += 1;
                            self.skip_blanks();
                            flags.write = self.read_filename()?;
                            break;
                        }
                        Some(b'0'..=b'9') => {
                            flags.nth = self.read_num()? as usize;
                        }
                        _ => break,
                    }
                }
                Ok(Cmd::Substitute {
                    re,
                    repl,
                    ext: self.extended_hint,
                    flags,
                })
            }
            b'd' => Ok(Cmd::Delete),
            b'D' => Ok(Cmd::DeleteFirst),
            b'p' => Ok(Cmd::Print),
            b'P' => Ok(Cmd::PrintFirst),
            b'n' => Ok(Cmd::Next),
            b'N' => Ok(Cmd::AppendNext),
            b'q' => {
                let _ = self.read_num_opt();
                Ok(Cmd::Quit(false))
            }
            b'Q' => {
                let _ = self.read_num_opt();
                Ok(Cmd::Quit(true))
            }
            b'y' => {
                self.skip_blanks();
                let delim = self
                    .bump()
                    .ok_or_else(|| SedError::Parse("y: missing delimiter".into()))?;
                let from = self.read_delim(delim)?;
                let to = self.read_delim(delim)?;
                if from.chars().count() != to.chars().count() {
                    return Err(SedError::Parse("y: sets differ in length".into()));
                }
                Ok(Cmd::Translit { from, to })
            }
            b'a' | b'i' | b'c' => {
                if self.peek() == Some(b'\\') {
                    self.pos += 1;
                }
                self.skip_blanks();
                let text = self.read_text();
                Ok(match c {
                    b'a' => Cmd::AppendText(text),
                    b'i' => Cmd::InsertText(text),
                    _ => Cmd::ChangeText(text),
                })
            }
            b'r' => {
                self.skip_blanks();
                Ok(Cmd::ReadFile(self.read_filename()?))
            }
            b'w' => {
                self.skip_blanks();
                Ok(Cmd::WriteFile(self.read_filename()?))
            }
            b'h' => Ok(Cmd::HoldCopy),
            b'H' => Ok(Cmd::HoldAppend),
            b'g' => Ok(Cmd::PatternCopy),
            b'G' => Ok(Cmd::PatternAppend),
            b'x' => Ok(Cmd::Exchange),
            b':' => {
                self.skip_blanks();
                Ok(Cmd::Label(self.read_filename()?))
            }
            b'b' => {
                self.skip_blanks();
                Ok(Cmd::Branch(self.read_filename()?))
            }
            b't' => {
                self.skip_blanks();
                Ok(Cmd::TestBranch(self.read_filename()?))
            }
            b'{' => {
                self.skip_blanks();
                let inner = self.parse_cmd_list()?;
                self.skip_blanks();
                self.eat(b'}')?;
                Ok(Cmd::Block(inner))
            }
            b'#' => {
                while !matches!(self.peek(), None | Some(b'\n')) {
                    self.pos += 1;
                }
                Ok(Cmd::Noop)
            }
            b'=' => Ok(Cmd::LineNum),
            other => Err(SedError::Parse(format!(
                "unknown command '{}' near offset {}",
                other as char,
                self.pos - 1
            ))),
        }
    }
}

pub fn parse_rules(src: &str) -> Result<Vec<Rule>, SedError> {
    let mut p = P {
        src: src.as_bytes(),
        pos: 0,
        extended_hint: false,
    };
    p.parse_rules()
}

pub fn parse_rules_ext(src: &str, extended: bool) -> Result<Vec<Rule>, SedError> {
    let mut p = P {
        src: src.as_bytes(),
        pos: 0,
        extended_hint: extended,
    };
    p.parse_rules()
}

// ---------- flatten ----------

fn flatten(cmds: &[Cmd], addr: Option<Addr>, negated: bool, out: &mut Vec<Step>) {
    for c in cmds {
        match c {
            Cmd::Block(inner) => flatten(inner, addr.clone(), negated, out),
            other => out.push(Step {
                addr: addr.clone(),
                negated,
                cmd: other.clone(),
            }),
        }
    }
}

impl Script {
    pub fn compile(rules: Vec<Rule>, quiet: bool, extended: bool) -> Self {
        let mut steps = Vec::new();
        for r in &rules {
            let addr = match &r.addr {
                Addr::Any => None,
                a => Some(a.clone()),
            };
            flatten(&r.cmds, addr, r.negated, &mut steps);
        }
        Script {
            steps,
            quiet,
            extended,
        }
    }

    pub fn from_source(src: &str, quiet: bool, extended: bool) -> Result<Self, SedError> {
        let rules = parse_rules_ext(src, extended)?;
        Ok(Self::compile(rules, quiet, extended))
    }
}

// ---------- engine ----------

#[derive(Clone, Copy, PartialEq)]
enum Flow {
    Normal,
    NextCycle,
    NextCycleWithLine,
    QuitAll,
}

pub struct Engine<'a> {
    script: &'a Script,
    pattern: String,
    hold: String,
    line_no: u64,
    pending_line: Vec<u8>,
    subst_flag: bool,
    range_state: HashMap<usize, bool>,
    labels: HashMap<String, usize>,
    regex_cache: HashMap<String, Regex>,
    deferred: Vec<String>,         // a/r text flushed after cycle output
    cycle_replace: Option<String>, // c text
}

impl<'a> Engine<'a> {
    pub fn new(script: &'a Script) -> Self {
        let mut labels = HashMap::new();
        for (i, st) in script.steps.iter().enumerate() {
            if let Cmd::Label(l) = &st.cmd {
                labels.insert(l.clone(), i + 1);
            }
        }
        Engine {
            script,
            pattern: String::new(),
            hold: String::new(),
            line_no: 0,
            pending_line: Vec::new(),
            subst_flag: false,
            range_state: HashMap::new(),
            labels,
            regex_cache: HashMap::new(),
            deferred: Vec::new(),
            cycle_replace: None,
        }
    }

    fn re(&mut self, pat: &str, icase: bool, ext: bool) -> Result<Regex, SedError> {
        let key = format!(
            "{}{}{}",
            if icase { "i" } else { "" },
            if ext { "e" } else { "b" },
            pat
        );
        if let Some(r) = self.regex_cache.get(&key) {
            return Ok(r.clone());
        }
        let r = compile_regex(pat, ext, icase)?;
        self.regex_cache.insert(key, r.clone());
        Ok(r)
    }

    fn addr_simple(&mut self, addr: &Addr, pat: &str, last: bool) -> Result<bool, SedError> {
        Ok(match addr {
            Addr::Any => true,
            Addr::Line(n) => self.line_no == *n,
            Addr::Last => last,
            Addr::Regex(p, ic) => self.re(p, *ic, self.script.extended)?.is_match(pat),
            Addr::Step { first, step } => {
                self.line_no >= *first && (self.line_no - first).is_multiple_of(*step)
            }
            Addr::Range { .. } => unreachable!("ranges handled in rule_fires"),
        })
    }

    fn rule_fires(
        &mut self,
        idx: usize,
        step: &Step,
        pat: &str,
        last: bool,
    ) -> Result<bool, SedError> {
        let m = match &step.addr {
            Some(Addr::Range { a, b }) => {
                let active = *self.range_state.get(&idx).unwrap_or(&false);
                if active {
                    if self.addr_simple(b, pat, last)? {
                        self.range_state.insert(idx, false);
                    }
                    true
                } else if self.addr_simple(a, pat, last)? {
                    self.range_state.insert(idx, true);
                    // GNU: a regex addr2 is not tested on the line where
                    // the range starts.
                    if !matches!(**b, Addr::Regex(..)) && self.addr_simple(b, pat, last)? {
                        self.range_state.insert(idx, false);
                    }
                    true
                } else {
                    false
                }
            }
            Some(a) => self.addr_simple(a, pat, last)?,
            None => true,
        };
        Ok(m)
    }

    fn expand_repl(&self, repl: &str, caps: &regex::Captures) -> String {
        let mut out = String::new();
        let b = repl.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let c = b[i] as char;
            if c == '&' {
                out.push_str(caps.get(0).map(|m| m.as_str()).unwrap_or(""));
                i += 1;
            } else if c == '\\' && i + 1 < b.len() {
                let n = b[i + 1] as char;
                if n.is_ascii_digit() {
                    let idx = n.to_digit(10).unwrap() as usize;
                    if let Some(g) = caps.get(idx) {
                        out.push_str(g.as_str());
                    }
                    i += 2;
                } else {
                    match n {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        other => out.push(other),
                    }
                    i += 2;
                }
            } else {
                out.push(c);
                i += 1;
            }
        }
        out
    }

    fn do_subst(
        &mut self,
        re: &str,
        repl: &str,
        ext: bool,
        flags: &SubstFlags,
        out: &mut dyn Write,
    ) -> Result<bool, SedError> {
        let cre = self.re(re, flags.ignore_case, ext)?;
        let mut changed = false;
        if flags.global {
            let mut pieces: Vec<String> = Vec::new();
            let mut last_end = 0usize;
            let mut seen = 0usize;
            for m in cre.find_iter(&self.pattern) {
                seen += 1;
                if flags.nth > 0 && seen != flags.nth {
                    continue;
                }
                pieces.push(self.pattern[last_end..m.start()].to_string());
                // captures for group refs: run captures on the matched region
                // anchored at the same offset so \1..\9 resolve correctly.
                let rep = match cre.captures(&self.pattern[m.start()..]) {
                    Some(c) if c.get(0).map(|g| g.start()) == Some(0) => self.expand_repl(repl, &c),
                    _ => {
                        // fallback: treat & as whole match
                        let mut r = String::new();
                        let bb = repl.as_bytes();
                        let mut i = 0;
                        while i < bb.len() {
                            if bb[i] == b'&' {
                                r.push_str(m.as_str());
                            } else if bb[i] == b'\\' && i + 1 < bb.len() {
                                r.push(bb[i + 1] as char);
                                i += 1;
                            } else {
                                r.push(bb[i] as char);
                            }
                            i += 1;
                        }
                        r
                    }
                };
                pieces.push(rep);
                last_end = m.end();
                changed = true;
            }
            pieces.push(self.pattern[last_end..].to_string());
            self.pattern = pieces.concat();
        } else {
            let target = if flags.nth > 0 {
                cre.find_iter(&self.pattern).nth(flags.nth - 1)
            } else {
                cre.find(&self.pattern)
            };
            if let Some(m) = target {
                let rep = match cre.captures(&self.pattern[m.start()..]) {
                    Some(c) if c.get(0).map(|g| g.start()) == Some(0) => self.expand_repl(repl, &c),
                    _ => repl.to_string(),
                };
                self.pattern = format!(
                    "{}{}{}",
                    &self.pattern[..m.start()],
                    rep,
                    &self.pattern[m.end()..]
                );
                changed = true;
            }
        }
        if changed {
            self.subst_flag = true;
            if !flags.write.is_empty() {
                let _ = writeln!(out, "{}", self.pattern);
            }
        }
        Ok(changed)
    }

    fn write_file(&self, name: &str, text: &str) -> Result<(), SedError> {
        use std::io::Write as _;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(name)
            .map_err(|e| SedError::Io(format!("{name}: {e}")))?;
        writeln!(f, "{text}").map_err(|e| SedError::Io(e.to_string()))
    }

    fn reset_cycle(&mut self) {
        self.subst_flag = false;
        self.deferred.clear();
        self.cycle_replace = None;
    }

    /// Load `pending_line` into the pattern space and run one full cycle.
    fn run_cycle<R: BufRead>(
        &mut self,
        out: &mut dyn Write,
        la: &mut Lookahead<'_, R>,
        last: bool,
    ) -> Result<Flow, SedError> {
        let raw = std::mem::take(&mut self.pending_line);
        self.pattern = String::from_utf8_lossy(&raw).into_owned();
        if self.pattern.ends_with('\n') {
            self.pattern.pop();
        }
        self.reset_cycle();
        self.exec_steps(out, la, last)
    }

    /// Execute the step list against the current pattern space, including
    /// D-command restarts. Cycle state must already be reset by caller.
    fn exec_steps<R: BufRead>(
        &mut self,
        out: &mut dyn Write,
        la: &mut Lookahead<'_, R>,
        last: bool,
    ) -> Result<Flow, SedError> {
        'restart: loop {
            let mut end_script = false;
            let mut pc = 0usize;
            loop {
                if pc >= self.script.steps.len() {
                    break;
                }
                let step = self.script.steps[pc].clone();
                let pat = self.pattern.clone();
                let fires = match &step.addr {
                    None => true,
                    Some(_) => self.rule_fires(pc, &step, &pat, last)?,
                };
                if fires != step.negated {
                    match &step.cmd {
                        Cmd::Noop | Cmd::Label(_) => {}
                        Cmd::Delete => return Ok(Flow::NextCycle),
                        Cmd::DeleteFirst => {
                            if let Some(pos) = self.pattern.find('\n') {
                                self.pattern = self.pattern[pos + 1..].to_string();
                                self.reset_cycle();
                                continue 'restart;
                            }
                            return Ok(Flow::NextCycle);
                        }
                        Cmd::Print => {
                            writeln!(out, "{}", self.pattern)
                                .map_err(|e| SedError::Io(e.to_string()))?;
                        }
                        Cmd::PrintFirst => {
                            let first = self.pattern.split('\n').next().unwrap_or("");
                            writeln!(out, "{first}").map_err(|e| SedError::Io(e.to_string()))?;
                        }
                        Cmd::Next => {
                            if !self.script.quiet {
                                writeln!(out, "{}", self.pattern)
                                    .map_err(|e| SedError::Io(e.to_string()))?;
                            }
                            self.flush_deferred(out)?;
                            match la.take()? {
                                Some(l) => {
                                    self.line_no += 1;
                                    self.pending_line = l;
                                    return Ok(Flow::NextCycleWithLine);
                                }
                                None => return Ok(Flow::QuitAll),
                            }
                        }
                        Cmd::AppendNext => {
                            match la.take()? {
                                Some(l) => {
                                    self.line_no += 1;
                                    let mut s = l;
                                    if s.ends_with(b"\n") {
                                        s.pop();
                                    }
                                    self.pattern.push('\n');
                                    self.pattern.push_str(&String::from_utf8_lossy(&s));
                                }
                                None => {
                                    // GNU: N on last line ends input; the
                                    // pattern space is still printed.
                                    end_script = true;
                                    break;
                                }
                            }
                        }
                        Cmd::Quit(no_print) => {
                            if !*no_print && !self.script.quiet {
                                writeln!(out, "{}", self.pattern)
                                    .map_err(|e| SedError::Io(e.to_string()))?;
                            }
                            self.flush_deferred(out)?;
                            return Ok(Flow::QuitAll);
                        }
                        Cmd::Substitute {
                            re,
                            repl,
                            ext,
                            flags,
                        } => {
                            let changed = self.do_subst(re, repl, *ext, flags, out)?;
                            if flags.print && changed {
                                writeln!(out, "{}", self.pattern)
                                    .map_err(|e| SedError::Io(e.to_string()))?;
                            }
                        }
                        Cmd::Translit { from, to } => {
                            let mut map = [0u8; 256];
                            for (i, m) in map.iter_mut().enumerate() {
                                *m = i as u8;
                            }
                            let fb: Vec<char> = from.chars().collect();
                            let tb: Vec<char> = to.chars().collect();
                            for (i, &f) in fb.iter().enumerate() {
                                map[f as usize] = tb[i] as u8;
                            }
                            let bytes = self.pattern.clone().into_bytes();
                            let np: Vec<u8> = bytes.iter().map(|&b| map[b as usize]).collect();
                            self.pattern = String::from_utf8_lossy(&np).into_owned();
                        }
                        Cmd::AppendText(t) => self.deferred.push(format!("{t}\n")),
                        Cmd::InsertText(t) => {
                            writeln!(out, "{t}").map_err(|e| SedError::Io(e.to_string()))?;
                        }
                        Cmd::ChangeText(t) => {
                            self.cycle_replace = Some(format!("{t}\n"));
                            break;
                        }
                        Cmd::ReadFile(f) => {
                            if let Ok(content) = fs::read_to_string(f) {
                                let mut c = content;
                                if !c.ends_with('\n') {
                                    c.push('\n');
                                }
                                self.deferred.push(c);
                            }
                        }
                        Cmd::WriteFile(f) => {
                            self.write_file(f, &self.pattern)?;
                        }
                        Cmd::HoldCopy => self.hold = self.pattern.clone(),
                        Cmd::HoldAppend => {
                            self.hold.push('\n');
                            self.hold.push_str(&self.pattern);
                        }
                        Cmd::PatternCopy => self.pattern = self.hold.clone(),
                        Cmd::PatternAppend => {
                            self.pattern.push('\n');
                            self.pattern.push_str(&self.hold);
                        }
                        Cmd::Exchange => std::mem::swap(&mut self.pattern, &mut self.hold),
                        Cmd::LineNum => {
                            writeln!(out, "{}", self.line_no)
                                .map_err(|e| SedError::Io(e.to_string()))?;
                        }
                        Cmd::Branch(l) => {
                            pc = *self.labels.get(l).unwrap_or(&self.script.steps.len());
                            continue;
                        }
                        Cmd::TestBranch(l) => {
                            if self.subst_flag {
                                self.subst_flag = false;
                                pc = *self.labels.get(l).unwrap_or(&self.script.steps.len());
                                continue;
                            }
                        }
                        Cmd::Block(_) => unreachable!("blocks flattened"),
                    }
                }
                pc += 1;
            }
            if let Some(t) = self.cycle_replace.take() {
                write!(out, "{t}").map_err(|e| SedError::Io(e.to_string()))?;
            } else if !self.script.quiet {
                writeln!(out, "{}", self.pattern).map_err(|e| SedError::Io(e.to_string()))?;
            }
            self.flush_deferred(out)?;
            return if end_script {
                Ok(Flow::QuitAll)
            } else {
                Ok(Flow::Normal)
            };
        }
    }

    fn flush_deferred(&mut self, out: &mut dyn Write) -> Result<(), SedError> {
        for d in self.deferred.drain(..) {
            write!(out, "{d}").map_err(|e| SedError::Io(e.to_string()))?;
        }
        Ok(())
    }
}

/// One-line lookahead over the input stream. `next` always holds the line
/// after the one currently being processed (or None at EOF), which is what
/// makes `$` addressing and `N`/`n` cheap.
struct Lookahead<'r, R: BufRead> {
    input: &'r mut R,
    next: Option<Vec<u8>>,
}

impl<'r, R: BufRead> Lookahead<'r, R> {
    /// Consume the lookahead line; refill it from the stream.
    fn take(&mut self) -> Result<Option<Vec<u8>>, SedError> {
        match self.next.take() {
            Some(l) => {
                self.next = read_line(self.input)?;
                Ok(Some(l))
            }
            None => Ok(None),
        }
    }
    fn is_eof(&self) -> bool {
        self.next.is_none()
    }
}

/// Drive the editor over `input` lines, writing results to `out`.
pub fn run<R: BufRead, W: Write>(
    script: &Script,
    input: &mut R,
    out: &mut W,
) -> Result<(), SedError> {
    let mut eng = Engine::new(script);
    let mut cur = read_line(input)?;
    let mut la = Lookahead {
        next: read_line(input)?,
        input,
    };
    while let Some(line) = cur.take() {
        eng.line_no += 1;
        eng.pending_line = line;
        let mut last = la.is_eof();
        loop {
            let flow = eng.run_cycle(out, &mut la, last)?;
            match flow {
                Flow::Normal | Flow::NextCycle => break,
                Flow::NextCycleWithLine => {
                    last = la.is_eof();
                    continue;
                }
                Flow::QuitAll => return Ok(()),
            }
        }
        cur = la.next.take();
        la.next = read_line(la.input)?;
    }
    Ok(())
}

fn read_line(input: &mut dyn BufRead) -> Result<Option<Vec<u8>>, SedError> {
    let mut buf = Vec::new();
    match input.read_until(b'\n', &mut buf) {
        Ok(0) => Ok(None),
        Ok(_) => Ok(Some(buf)),
        Err(e) => Err(SedError::Io(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn do_run(script: &str, input: &str) -> String {
        do_run_ext(script, input, false)
    }
    fn do_run_ext(script: &str, input: &str, quiet: bool) -> String {
        let s = Script::from_source(script, quiet, false).unwrap();
        let mut inp = Cursor::new(input.as_bytes().to_vec());
        let mut out = Vec::new();
        super::run(&s, &mut inp, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn substitute_basic() {
        assert_eq!(do_run("s/foo/bar/", "foo\nbaz\n"), "bar\nbaz\n");
        assert_eq!(do_run("s/o/O/g", "foo\n"), "fOO\n");
    }
    #[test]
    fn substitute_backrefs() {
        assert_eq!(
            do_run("s/\\(a*\\) \\(b*\\)/[\\2][\\1]/", "aaa bbb\n"),
            "[bbb][aaa]\n"
        );
    }
    #[test]
    fn addresses() {
        assert_eq!(do_run("2d", "a\nb\nc\n"), "a\nc\n");
        assert_eq!(do_run("2!d", "a\nb\nc\n"), "b\n");
        assert_eq!(do_run("$d", "a\nb\n"), "a\n");
        assert_eq!(do_run("/b/d", "a\nb\nc\n"), "a\nc\n");
        assert_eq!(do_run("1~2d", "a\nb\nc\nd\n"), "b\nd\n");
    }
    #[test]
    fn ranges() {
        assert_eq!(do_run("2,3d", "a\nb\nc\nd\n"), "a\nd\n");
        assert_eq!(do_run("1,/c/d", "a\nb\nc\nd\n"), "d\n");
        assert_eq!(do_run("/a/,/c/d", "a\nb\nc\nd\n"), "d\n");
    }
    #[test]
    fn quiet_print() {
        assert_eq!(do_run_ext("2p", "a\nb\nc\n", true), "b\n");
        assert_eq!(do_run_ext("s/b/B/p", "a\nb\nc\n", true), "B\n");
    }
    #[test]
    fn hold_space() {
        assert_eq!(do_run("h; x; s/.*/<&>/", "hi\n"), "<hi>\n");
        assert_eq!(
            do_run("1{h};2{H};3{g;p}", "p\nq\nr\n"),
            "p\nq\np\nq\np\nq\n"
        );
    }
    #[test]
    fn translit() {
        assert_eq!(do_run("y/abc/xyz/", "abc cab\n"), "xyz zxy\n");
    }
    #[test]
    fn multi_line() {
        assert_eq!(do_run("N; s/\\n/ /", "l1\nl2\nl3\n"), "l1 l2\nl3\n");
        assert_eq!(do_run("N;D", "a\nb\nc\nd\n"), "d\n");
    }
    #[test]
    fn branches() {
        assert_eq!(do_run("s/a/b/; t done; s/a/c/; :done", "aaa\n"), "baa\n");
        assert_eq!(do_run("/z/b end; s/t/T/; :end", "test\n"), "Test\n");
    }
    #[test]
    fn text_cmds() {
        assert_eq!(do_run("1i ins", "a\nb\n"), "ins\na\nb\n");
        assert_eq!(do_run("1a app", "a\nb\n"), "a\napp\nb\n");
        assert_eq!(do_run("2c chg", "a\nb\nc\n"), "a\nchg\nc\n");
    }
    #[test]
    fn quit() {
        assert_eq!(do_run("2Q", "a\nb\nc\n"), "a\n");
        assert_eq!(do_run("2q", "a\nb\nc\n"), "a\nb\n");
    }
    #[test]
    fn ere_mode() {
        let s = Script::from_source("s/[0-9]+/#/g", false, true).unwrap();
        let mut inp = Cursor::new(b"a1b22c333\n".to_vec());
        let mut out = Vec::new();
        super::run(&s, &mut inp, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "a#b#c#\n");
    }
    #[test]
    fn bre_vs_ere() {
        // BRE: unescaped + is literal
        assert_eq!(do_run("s/a+/X/", "a+\naa\n"), "X\naa\n");
        // escaped \+ is ERE-ish in BRE
        assert_eq!(do_run("s/a\\+/X/", "aa\n"), "X\n");
    }
}
