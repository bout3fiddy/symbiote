use serde::Serialize;

const FUNCTIONS_MAX: usize = 4096;
const DEPTH_MAX: usize = 512;
const NAME_BYTES_MAX: usize = 80;
const TEXT_BYTES_MAX: usize = 4 * 1024 * 1024;
const _: () = {
    assert!(DEPTH_MAX < FUNCTIONS_MAX);
    assert!(NAME_BYTES_MAX > 8);
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Family {
    Braces,
    Script,
    Indents,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Fork {
    pub line: u32,
    pub kind: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct Function {
    pub name: String,
    pub line: u32,
    pub lines: u32,
    pub branches: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub forks: Vec<Fork>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Measure {
    pub lines: u32,
    pub branches: u32,
    pub functions: Vec<Function>,
}

pub fn family(path: &str) -> Option<Family> {
    assert!(!path.is_empty());
    let (_, ending) = path.rsplit_once('.')?;
    assert!(!ending.contains('.'));
    match ending {
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" => Some(Family::Script),
        "rs" | "go" | "zig" | "swift" | "c" | "h" | "cc" | "cpp" | "java" | "kt" | "cs" => {
            Some(Family::Braces)
        }
        "py" => Some(Family::Indents),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Inside {
    Code,
    Line,
    Block,
    Quote(u8),
    Pattern(bool),
}

fn opens_pattern(blank: &[u8]) -> bool {
    let kept = blank.iter().rposition(|b| !b.is_ascii_whitespace());
    let Some(at) = kept else {
        return true;
    };
    assert!(at < blank.len());
    assert!(!blank[at].is_ascii_whitespace());
    b"(,=:[!&|?{};>+".contains(&blank[at]) || blank[..=at].ends_with(b"return")
}

fn quote_starts(text: &[u8], at: usize, family: Family) -> bool {
    assert!(at < text.len());
    assert!(TEXT_BYTES_MAX >= text.len());
    match text[at] {
        b'"' => true,
        b'`' => family == Family::Script,
        b'\'' if family == Family::Braces => {
            text.get(at + 2) == Some(&b'\'') || text.get(at + 1) == Some(&b'\\')
        }
        b'\'' => true,
        _ => false,
    }
}

fn enter(text: &[u8], at: usize, family: Family, out: &[u8]) -> Inside {
    assert!(at < text.len());
    assert_eq!(out.len(), at);
    let next = text.get(at + 1).copied().unwrap_or(0);
    let slashes = family != Family::Indents;
    match (text[at], next) {
        (b'#', _) if !slashes => Inside::Line,
        (b'/', b'/') if slashes => Inside::Line,
        (b'/', b'*') if slashes => Inside::Block,
        (b'/', _) if family == Family::Script && opens_pattern(out) => Inside::Pattern(false),
        _ if quote_starts(text, at, family) => Inside::Quote(text[at]),
        _ => Inside::Code,
    }
}

fn blanked(text: &[u8], family: Family) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut state = Inside::Code;
    let mut at = 0;
    while at < text.len() {
        let byte = text[at];
        let keep = if byte == b'\n' { b'\n' } else { b' ' };
        if state == Inside::Code {
            state = enter(text, at, family, &out);
            out.push(if state == Inside::Code { byte } else { keep });
            at += 1;
            continue;
        }
        let escaped = byte == b'\\' && !matches!(state, Inside::Line | Inside::Block);
        state = match state {
            Inside::Line if byte == b'\n' => Inside::Code,
            Inside::Block if byte == b'/' && text[at - 1] == b'*' => Inside::Code,
            Inside::Quote(mark) if byte == mark => Inside::Code,
            Inside::Quote(mark) if byte == b'\n' && mark == b'\'' => Inside::Code,
            Inside::Pattern(_) if byte == b'\n' => Inside::Code,
            Inside::Pattern(_) if byte == b'[' => Inside::Pattern(true),
            Inside::Pattern(_) if byte == b']' => Inside::Pattern(false),
            Inside::Pattern(false) if byte == b'/' => Inside::Code,
            kept => kept,
        };
        out.push(keep);
        at += 1;
        if escaped && at < text.len() {
            out.push(if text[at] == b'\n' { b'\n' } else { b' ' });
            at += 1;
        }
    }
    assert_eq!(at, text.len());
    assert_eq!(out.len(), text.len());
    out
}

fn kind_of(word: &str) -> Option<&'static str> {
    assert!(!word.is_empty());
    let kind = match word {
        "if" | "elif" | "guard" => "if",
        "for" | "while" | "loop" => "loop",
        "case" => "case",
        "catch" | "except" => "catch",
        _ => return None,
    };
    assert!(!kind.is_empty());
    Some(kind)
}

fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

struct Walk<'a> {
    code: &'a [u8],
    line: u32,
    word: String,
    before: String,
    assigned: String,
    called: Vec<String>,
    closed: Option<String>,
    pending: Option<String>,
    open: Vec<Option<usize>>,
    out: Measure,
}

impl Walk<'_> {
    fn branch(&mut self, kind: &'static str) {
        self.out.branches += 1;
        let inner = self.open.iter().rev().find_map(|each| *each);
        if let Some(index) = inner {
            let line = self.line;
            let function = &mut self.out.functions[index];
            function.branches += 1;
            function.forks.push(Fork { line, kind });
            assert!(function.branches <= self.out.branches + 1);
        }
        assert!(self.out.branches > 0);
    }

    fn word(&mut self, word: &str) {
        assert!(!word.is_empty());
        assert!(word.bytes().all(is_name));
        if let Some(kind) = kind_of(word) {
            self.branch(kind);
        }
        if matches!(&*self.word, "function" | "fn" | "func") {
            self.pending = Some(word.to_owned());
        } else if word == "function" {
            self.pending = Some(self.assigned.clone());
        }
        self.before = std::mem::replace(&mut self.word, word.to_owned());
    }

    fn start(&mut self) {
        let method = self.closed.take().filter(|name| {
            !name.is_empty()
                && kind_of(name).is_none()
                && !matches!(&**name, "switch" | "with" | "function" | "match" | "return")
        });
        let name = self.pending.take().or(method);
        assert!(self.open.len() <= DEPTH_MAX);
        assert!(self.out.functions.len() <= FUNCTIONS_MAX);
        let room = self.out.functions.len() < FUNCTIONS_MAX;
        let index = name.filter(|_| room).map(|mut name| {
            name.truncate(NAME_BYTES_MAX);
            self.out.functions.push(Function {
                name,
                line: self.line,
                lines: 1,
                branches: 1,
                forks: vec![],
            });
            self.out.functions.len() - 1
        });
        if self.open.len() < DEPTH_MAX {
            self.open.push(index);
        }
    }

    fn end(&mut self) {
        if let Some(Some(index)) = self.open.pop() {
            let function = &mut self.out.functions[index];
            assert!(self.line >= function.line);
            function.lines = self.line - function.line + 1;
            assert!(function.lines > 0);
        }
        self.closed = None;
        self.pending = None;
    }

    fn mark(&mut self, at: usize) {
        assert!(at < self.code.len());
        let next = self.code.get(at + 1).copied().unwrap_or(0);
        let last = at.checked_sub(1).map_or(b' ', |k| self.code[k]);
        match self.code[at] {
            b'\n' => self.line += 1,
            b'{' => self.start(),
            b'}' => self.end(),
            b'(' if self.called.len() < DEPTH_MAX => {
                let touching = is_name(last) || last == b'>';
                self.called.push(if touching || last == b' ' {
                    self.word.clone()
                } else {
                    String::new()
                });
            }
            b')' => self.closed = self.called.pop(),
            b';' | b',' => {
                self.closed = None;
                self.pending = None;
            }
            b'=' if next == b'>' => self.pending = Some(self.assigned.clone()),
            b'=' if next != b'=' && !b"=!<>+-*/|&?".contains(&last) => {
                self.assigned = if matches!(&*self.before, "const" | "let" | "var") {
                    self.word.clone()
                } else {
                    self.assigned.clone()
                };
            }
            b':' if last != b')' && self.called.is_empty() => self.assigned = self.word.clone(),
            b'&' if next == b'&' => self.branch("both"),
            b'|' if next == b'|' && last != b'(' => self.branch("either"),
            b'?' if next == b'?' => self.branch("missing"),
            b'?' if next == b' ' && last == b' ' => self.branch("choice"),
            _ => {}
        }
        assert!(self.line > 0);
    }
}

fn braces(code: &[u8]) -> Measure {
    let mut walk = Walk {
        code,
        line: 1,
        word: String::new(),
        before: String::new(),
        assigned: String::new(),
        called: vec![],
        closed: None,
        pending: None,
        open: vec![],
        out: Measure::default(),
    };
    let mut at = 0;
    while at < code.len() {
        if !is_name(code[at]) {
            walk.mark(at);
            at += 1;
            continue;
        }
        let end = code[at..]
            .iter()
            .position(|b| !is_name(*b))
            .map_or(code.len(), |long| at + long);
        assert!(end > at);
        walk.word(&String::from_utf8_lossy(&code[at..end]));
        at = end;
    }
    assert_eq!(at, code.len());
    walk.out
}

fn indents(code: &str) -> Measure {
    let mut out = Measure::default();
    let mut open: Vec<(usize, usize)> = vec![];
    for (index, line) in code.lines().enumerate() {
        let body = line.trim_start();
        if body.is_empty() {
            continue;
        }
        let deep = line.len() - body.len();
        while open.last().is_some_and(|(indent, _)| *indent >= deep) {
            open.pop();
        }
        let row = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let named = body
            .strip_prefix("async ")
            .unwrap_or(body)
            .strip_prefix("def ");
        if let Some(rest) = named.filter(|_| out.functions.len() < FUNCTIONS_MAX) {
            open.push((deep, out.functions.len()));
            out.functions.push(Function {
                name: rest.chars().take_while(|c| *c != '(').collect(),
                line: row,
                lines: 1,
                branches: 1,
                forks: vec![],
            });
        }
        let words = body.split(|c: char| !c.is_alphanumeric() && c != '_');
        let kinds = words.filter_map(|word| match word {
            "" => None,
            "and" => Some("both"),
            "or" => Some("either"),
            _ => kind_of(word),
        });
        let forks: Vec<Fork> = kinds.map(|kind| Fork { line: row, kind }).collect();
        let count = u32::try_from(forks.len()).unwrap_or(u32::MAX);
        out.branches = out.branches.saturating_add(count);
        for (_, index) in &open {
            let function = &mut out.functions[*index];
            function.lines = row - function.line + 1;
        }
        if let Some((_, index)) = open.last() {
            out.functions[*index].branches += count;
            out.functions[*index].forks.extend(forks);
        }
    }
    assert!(out.functions.len() <= FUNCTIONS_MAX);
    let is_whole = |f: &Function| f.line > 0 && f.forks.len() + 1 == f.branches as usize;
    assert!(out.functions.iter().all(is_whole));
    out
}

pub fn measure(path: &str, text: &[u8]) -> Measure {
    let Some(family) = family(path).filter(|_| text.len() <= TEXT_BYTES_MAX) else {
        return Measure::default();
    };
    let code = blanked(text, family);
    let mut out = match family {
        Family::Indents => indents(&String::from_utf8_lossy(&code)),
        _ => braces(&code),
    };
    let lines = code
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.trim_ascii().is_empty())
        .count();
    out.lines = u32::try_from(lines).unwrap_or(u32::MAX);
    assert!(out.lines as usize <= text.len() + 1);
    assert!(out.functions.len() <= FUNCTIONS_MAX);
    out
}
