//! Static analysis of the shell and Python scripts a stage runs. It checks the syntax with the
//! interpreter the script names, collects the variables the script reads, and finds the known
//! bash 3.2 empty-array failure. It never runs the script itself.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The interpreter named by the shebang. `Other` still gets a syntax note, never a guess.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Interpreter {
    Sh,
    Bash,
    Python,
    Swift,
    Other(String),
}

impl Interpreter {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Sh => "sh",
            Self::Bash => "bash",
            Self::Python => "python3",
            Self::Swift => "swift",
            Self::Other(name) => name,
        }
    }
}

/// One parsed script. `required` depends on the stage environment, so it is computed per stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Script {
    pub path: PathBuf,
    pub interpreter: Interpreter,
    pub syntax_error: Option<String>,
    /// Variables the script assigns anywhere (including a source file).
    pub assigned: BTreeSet<String>,
    /// Variables the script reads with a default (`${VAR:-...}`), so `set -u` does not fail.
    pub defaulted: BTreeSet<String>,
    /// Variables the script reads without a default.
    pub referenced: BTreeSet<String>,
    /// Array names expanded without the bash 3.2 empty-array guard.
    pub unguarded_arrays: BTreeSet<String>,
    /// Literal `.`/`source` targets.
    pub sources: Vec<PathBuf>,
    /// Source targets that do not exist. The script would fail at `.`.
    pub missing_sources: Vec<PathBuf>,
}

impl Script {
    /// Variables that `set -u` requires from the environment: read without a default, never
    /// assigned by the script or one of its sources, and not supplied by the shell itself.
    pub fn required(&self, env: &BTreeMap<String, String>) -> BTreeSet<String> {
        self.referenced
            .iter()
            .filter(|name| is_environment_name(name))
            .filter(|name| !self.assigned.contains(*name))
            .filter(|name| !self.defaulted.contains(*name))
            .filter(|name| !shell_supplied(name))
            .filter(|name| !env.contains_key(*name))
            .cloned()
            .collect()
    }
}

/// Read and check one script. `root` resolves literal `$ROOT` source paths.
pub fn read(path: &Path, root: &Path) -> Result<Script, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    let shebang = text.lines().next().unwrap_or_default();
    let interpreter = interpreter(path, shebang);
    let syntax_error = syntax(path, &interpreter);
    let body = text
        .split_once('\n')
        .map(|(_, body)| body)
        .unwrap_or_default();
    let mut parsed = Parsed::default();
    parse(body, &mut parsed);
    let (sources, missing_sources): (Vec<PathBuf>, Vec<PathBuf>) = parsed
        .sources
        .into_iter()
        .map(|source| resolve_source(&source, path.parent(), root))
        .partition(|source| source.exists());
    Ok(Script {
        path: path.to_path_buf(),
        interpreter,
        syntax_error,
        assigned: parsed.assigned,
        defaulted: parsed.defaulted,
        referenced: parsed.referenced,
        unguarded_arrays: parsed.unguarded_arrays,
        sources,
        missing_sources,
    })
}

/// Fold the assignments and defaults of every source into the main script. References stay from
/// the main script; each source is checked separately by the caller.
pub fn merge_sources(script: &mut Script, sources: &[Script]) {
    for source in sources {
        script.assigned.extend(source.assigned.iter().cloned());
        script.defaulted.extend(source.defaulted.iter().cloned());
        script
            .missing_sources
            .extend(source.missing_sources.iter().cloned());
    }
}

fn interpreter(path: &Path, shebang: &str) -> Interpreter {
    let line = shebang.trim();
    let Some(rest) = line.strip_prefix("#!") else {
        return match path.extension().and_then(|value| value.to_str()) {
            Some("sh") => Interpreter::Sh,
            Some("bash") => Interpreter::Bash,
            Some("py") => Interpreter::Python,
            Some("swift") => Interpreter::Swift,
            _ => Interpreter::Other("no shebang".to_owned()),
        };
    };
    let rest = rest.trim();
    let rest = rest.strip_prefix("/usr/bin/env ").unwrap_or(rest);
    let rest = rest.strip_prefix("-S ").unwrap_or(rest);
    let program = rest.split_whitespace().next().unwrap_or("");
    let name = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program);
    match name {
        "sh" => Interpreter::Sh,
        "bash" => Interpreter::Bash,
        "python" | "python3" => Interpreter::Python,
        "swift" | "swiftc" => Interpreter::Swift,
        other => Interpreter::Other(other.to_owned()),
    }
}

fn syntax(path: &Path, interpreter: &Interpreter) -> Option<String> {
    let (program, args): (&str, Vec<&str>) = match interpreter {
        Interpreter::Sh => ("sh", vec!["-n"]),
        Interpreter::Bash => ("bash", vec!["-n"]),
        Interpreter::Python => (
            "python3",
            vec![
                "-c",
                "import sys; compile(open(sys.argv[1], 'rb').read(), sys.argv[1], 'exec')",
            ],
        ),
        // Swift needs the full SDK and is checked on the Mac only.
        Interpreter::Swift => return None,
        Interpreter::Other(_) => return None,
    };
    let output = match Command::new(program).args(args).arg(path).output() {
        Ok(output) => output,
        Err(error) => return Some(format!("{program} is not available: {error}")),
    };
    if output.status.success() {
        return None;
    }
    Some(format!(
        "{}: {}",
        interpreter.as_str(),
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

fn resolve_source(raw: &str, parent: Option<&Path>, root: &Path) -> PathBuf {
    let mut text = raw.trim().trim_matches('"').trim_matches('\'').to_owned();
    let mut rooted = false;
    for name in ["ROOT_DIR", "ROOT"] {
        let braced = format!("${{{name}}}");
        let plain = format!("${name}");
        if text.contains(&braced) || text.contains(&plain) {
            rooted = true;
        }
        text = text.replace(&braced, &root.to_string_lossy());
        text = text.replace(&plain, &root.to_string_lossy());
    }
    let path = PathBuf::from(text);
    if path.is_absolute() {
        path
    } else if rooted {
        // `$ROOT` was the whole prefix; with root="." the replacement starts with "./".
        path
    } else if let Some(rest) = path.to_str().and_then(|text| text.strip_prefix("./")) {
        root.join(rest)
    } else if let Some(parent) = parent {
        parent.join(path)
    } else {
        root.join(path)
    }
}

#[derive(Default)]
struct Parsed {
    assigned: BTreeSet<String>,
    defaulted: BTreeSet<String>,
    referenced: BTreeSet<String>,
    unguarded_arrays: BTreeSet<String>,
    sources: Vec<String>,
}

fn parse(body: &str, parsed: &mut Parsed) {
    let lines: Vec<&str> = body.lines().collect();
    let mut nounset = false;
    let mut arrays: BTreeSet<String> = BTreeSet::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        index += 1;
        if starts_comment(line) {
            continue;
        }
        if is_nounset(line) {
            nounset = true;
        }
        collect_assignments(line, parsed, &mut arrays);
        collect_source(line, parsed);
        scan_expansions(line, parsed);
        let delimiters = here_doc_delimiters(line);
        for delimiter in delimiters {
            while index < lines.len() {
                let candidate = lines[index].trim_start_matches('\t');
                index += 1;
                if candidate == delimiter {
                    break;
                }
            }
        }
    }
    if nounset {
        for name in arrays {
            let guarded = lines.iter().any(|line| {
                line.contains(&format!("${{{name}[@]+"))
                    || line.contains(&format!("${{{name}[@]:+"))
                    || line.contains(&format!("${{#{name}[@]}}"))
            });
            if guarded {
                continue;
            }
            let broken = lines
                .iter()
                .any(|line| line.contains(&format!("${{{name}[@]}}")));
            if broken {
                parsed.unguarded_arrays.insert(name);
            }
        }
    }
}

fn starts_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

fn is_nounset(line: &str) -> bool {
    let trimmed = line.trim();
    if let Some(options) = trimmed.strip_prefix("set ") {
        if options.split_whitespace().any(|option| option == "-o") {
            return options.split_whitespace().any(|option| option == "nounset");
        }
        return options
            .split_whitespace()
            .any(|option| option.starts_with('-') && option.contains('u'));
    }
    false
}

fn collect_assignments(line: &str, parsed: &mut Parsed, arrays: &mut BTreeSet<String>) {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let at_word_start = index == 0
            || matches!(
                bytes[index - 1],
                b' ' | b'\t' | b';' | b'&' | b'|' | b'(' | b'{'
            );
        if !at_word_start || !is_name_start(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len() && is_name_continue(bytes[index]) {
            index += 1;
        }
        let name = &line[start..index];
        let mut cursor = index;
        while cursor < bytes.len() && bytes[cursor] == b' ' {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'=' && bytes.get(cursor + 1) != Some(&b'=') {
            parsed.assigned.insert(name.to_owned());
            if bytes.get(cursor + 1) == Some(&b'(') {
                arrays.insert(name.to_owned());
            }
        }
        index = index.max(start + 1);
    }
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix("for ")
        && let Some(name) = rest.split_whitespace().next()
        && rest.split_whitespace().nth(1) == Some("in")
        && is_name(name)
    {
        parsed.assigned.insert(name.to_owned());
    }
    for keyword in ["read", "mapfile", "readarray"] {
        if let Some(position) = trimmed.find(keyword) {
            let before = trimmed[..position].trim();
            if !before.is_empty() && !before.ends_with([';', '&', '|']) {
                continue;
            }
            let mut words = trimmed[position..].split_whitespace();
            let _ = words.next();
            for word in words {
                if word.starts_with('-') {
                    continue;
                }
                let name = word.trim_matches(|c: char| c == '"' || c == '\'');
                if is_name(name) {
                    parsed.assigned.insert(name.to_owned());
                }
                break;
            }
        }
    }
    if let Some(position) = trimmed.find("printf -v ") {
        let tail = &trimmed[position + "printf -v ".len()..];
        if let Some(name) = tail.split_whitespace().next()
            && is_name(name)
        {
            parsed.assigned.insert(name.to_owned());
        }
    }
}

fn collect_source(line: &str, parsed: &mut Parsed) {
    let trimmed = line.trim();
    for prefix in [". ", "source "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let raw = rest.trim();
            if raw.starts_with('"') || raw.starts_with('\'') || raw.starts_with('$') {
                parsed.sources.push(raw.to_owned());
            }
            break;
        }
    }
}

fn scan_expansions(line: &str, parsed: &mut Parsed) {
    let bytes = line.as_bytes();
    let mut index = 0;
    let mut single = false;
    let mut double = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if single {
            if byte == b'\'' {
                single = false;
            }
            index += 1;
            continue;
        }
        if double && byte == b'"' {
            double = false;
            index += 1;
            continue;
        }
        if !double && byte == b'\'' {
            single = true;
            index += 1;
            continue;
        }
        if !double && byte == b'"' {
            double = true;
            index += 1;
            continue;
        }
        if byte == b'\\' {
            index += 2;
            continue;
        }
        if !double && byte == b'#' && comment_starts_at(bytes, index) {
            return;
        }
        if byte != b'$' {
            index += 1;
            continue;
        }
        let next = bytes.get(index + 1).copied();
        match next {
            Some(b'{') => {
                let (end, expansion) = read_braced(line, index + 2);
                if let Some((name, defaulted, array)) = braced_name(&expansion) {
                    if defaulted {
                        parsed.defaulted.insert(name.clone());
                    } else {
                        parsed.referenced.insert(name.clone());
                    }
                    if array {
                        let _ = name;
                    }
                }
                index = end;
            }
            Some(b'(') => {
                // Command or arithmetic substitution: keep scanning inside; a `$` there still
                // expands. Skip the opening parenthesis.
                index += 2;
            }
            Some(b'\'') | Some(b'"') => {
                // ANSI-C or locale string; no variable expansion in `$'...'`.
                index += 2;
            }
            Some(byte) if is_name_start(byte) => {
                let start = index + 1;
                let mut end = start + 1;
                while end < bytes.len() && is_name_continue(bytes[end]) {
                    end += 1;
                }
                parsed.referenced.insert(line[start..end].to_owned());
                index = end;
            }
            _ => {
                index += 2;
            }
        }
    }
}

fn comment_starts_at(bytes: &[u8], index: usize) -> bool {
    index == 0
        || matches!(
            bytes[index - 1],
            b' ' | b'\t' | b';' | b'&' | b'|' | b'(' | b'\n'
        )
}

fn read_braced(line: &str, start: usize) -> (usize, String) {
    let bytes = line.as_bytes();
    let mut depth = 1;
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return (index + 1, line[start..index].to_owned());
                }
            }
            b'\\' => index += 1,
            _ => {}
        }
        index += 1;
    }
    (bytes.len(), line[start..].to_owned())
}

/// Extract the variable name and whether the expansion supplies a default. `${#VAR}` and
/// `${VAR%...}` still read `VAR`; `${VAR:-x}` does not require it.
fn braced_name(expansion: &str) -> Option<(String, bool, bool)> {
    let mut text = expansion.trim();
    if let Some(rest) = text.strip_prefix('#') {
        text = rest;
    } else if let Some(rest) = text.strip_prefix('!') {
        text = rest;
    }
    let bytes = text.as_bytes();
    if bytes.is_empty() || !is_name_start(bytes[0]) {
        return None;
    }
    let mut end = 1;
    while end < bytes.len() && is_name_continue(bytes[end]) {
        end += 1;
    }
    let name = text[..end].to_owned();
    let mut rest = &text[end..];
    let mut array = false;
    if let Some(tail) = rest.strip_prefix('[') {
        array = true;
        if let Some(close) = tail.find(']') {
            rest = &tail[close + 1..];
        }
    }
    let defaulted = matches!(
        rest.as_bytes(),
        [b':', b'-', ..]
            | [b'-', ..]
            | [b':', b'=', ..]
            | [b'=', ..]
            | [b':', b'+', ..]
            | [b'+', ..]
    );
    Some((name, defaulted, array))
}

fn here_doc_delimiters(line: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let mut delimiters = Vec::new();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] == b'<' && bytes[index + 1] == b'<' {
            index += 2;
            if bytes.get(index) == Some(&b'-') {
                index += 1;
            }
            while bytes.get(index) == Some(&b' ') {
                index += 1;
            }
            let quote = bytes
                .get(index)
                .copied()
                .filter(|byte| *byte == b'\'' || *byte == b'"');
            if quote.is_some() {
                index += 1;
            }
            let start = index;
            while index < bytes.len() && is_delimiter_byte(bytes[index]) {
                index += 1;
            }
            if index > start {
                delimiters.push(line[start..index].to_owned());
            }
            if quote.is_some() && bytes.get(index) == quote.as_ref() {
                index += 1;
            }
            continue;
        }
        index += 1;
    }
    delimiters
}

fn is_delimiter_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

fn is_name_start(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphabetic()
}

fn is_name_continue(byte: u8) -> bool {
    is_name_start(byte) || byte.is_ascii_digit()
}

fn is_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    is_name_start(first) && bytes.all(is_name_continue)
}

/// Variables every POSIX shell or the shell itself provides. They are not the stage's job.
fn shell_supplied(name: &str) -> bool {
    matches!(
        name,
        "HOME"
            | "PATH"
            | "PWD"
            | "OLDPWD"
            | "IFS"
            | "SHELL"
            | "USER"
            | "LOGNAME"
            | "TMPDIR"
            | "LANG"
            | "TERM"
            | "TZ"
            | "HOSTNAME"
            | "OSTYPE"
            | "MACHTYPE"
            | "RANDOM"
            | "SRANDOM"
            | "SECONDS"
            | "LINENO"
            | "BASH_SOURCE"
            | "BASH_LINENO"
            | "FUNCNAME"
            | "PIPESTATUS"
            | "BASHPID"
            | "BASH_VERSION"
            | "BASH_SUBSHELL"
            | "EUID"
            | "UID"
            | "PPID"
            | "SHLVL"
            | "REPLY"
            | "OPTARG"
            | "OPTIND"
            | "_"
            // awk's own names, seen inside a quoted awk program.
            | "NF"
            | "NR"
            | "FNR"
            | "FS"
            | "OFS"
            | "ORS"
            | "RS"
            | "FILENAME"
            | "SUBSEP"
            | "RSTART"
            | "RLENGTH"
    ) || name.starts_with("LC_")
}

/// The environment names a Gate scripts reads are upper-case. A lower-case shell variable is a
/// local, not a stage input.
fn is_environment_name(name: &str) -> bool {
    name.chars().all(|character| {
        character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
    })
}
