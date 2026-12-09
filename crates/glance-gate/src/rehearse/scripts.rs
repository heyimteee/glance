//! Static analysis of the shell and Python scripts a stage runs. It checks syntax with the
//! interpreter the script names, collects the variables it reads, and finds the known bash 3.2
//! empty-array failure. It never runs the script itself.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Script {
    pub path: PathBuf,
    pub interpreter: Interpreter,
    pub syntax_error: Option<String>,
    pub assigned: BTreeSet<String>,
    pub defaulted: BTreeSet<String>,
    pub referenced: BTreeSet<String>,
    pub unguarded_arrays: BTreeSet<String>,
    pub sources: Vec<PathBuf>,
    pub missing_sources: Vec<PathBuf>,
}

impl Script {
    /// The environment names `set -u` requires: upper-case, read without a default, never
    /// assigned by the script or a source, and not provided by the shell itself.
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
    let Some(rest) = shebang.trim().strip_prefix("#!") else {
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
    if path.is_absolute() || rooted {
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
        if line.trim_start().starts_with('#') {
            continue;
        }
        if is_nounset(line) {
            nounset = true;
        }
        let clean = clean_line(line);
        collect_assignments(&clean, parsed, &mut arrays);
        collect_source(line, parsed);
        scan_expansions(&clean, parsed);
        for delimiter in here_doc_delimiters(line) {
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
                line.contains(&format!("${{#{name}[@]}}"))
                    || line.contains(&format!("${{{name}[@]+"))
                    || line.contains(&format!("${{{name}[@]:+"))
            });
            if !guarded
                && lines
                    .iter()
                    .any(|line| line.contains(&format!("${{{name}[@]}}")))
            {
                parsed.unguarded_arrays.insert(name);
            }
        }
    }
}

/// Drop a comment and every single-quoted span. Double quotes stay: `$` still expands there.
fn clean_line(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut single = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if single {
            if byte == b'\'' {
                single = false;
                out.push(' ');
            }
            index += 1;
            continue;
        }
        if byte == b'\'' {
            single = true;
            out.push(' ');
            index += 1;
            continue;
        }
        if byte == b'\\' {
            out.push(' ');
            index += 2;
            continue;
        }
        if byte == b'#' && comment_at(bytes, index) {
            break;
        }
        out.push(byte as char);
        index += 1;
    }
    out
}

fn comment_at(bytes: &[u8], index: usize) -> bool {
    index == 0
        || matches!(
            bytes[index - 1],
            b' ' | b'\t' | b';' | b'&' | b'|' | b'(' | b'\n'
        )
}

fn is_nounset(line: &str) -> bool {
    let trimmed = line.trim();
    let Some(options) = trimmed.strip_prefix("set ") else {
        return false;
    };
    if options.split_whitespace().any(|option| option == "-o") {
        return options.split_whitespace().any(|option| option == "nounset");
    }
    options
        .split_whitespace()
        .any(|option| option.starts_with('-') && option.contains('u'))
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
    if let Some(position) = trimmed.find("printf -v ")
        && let Some(name) = trimmed[position + "printf -v ".len()..]
            .split_whitespace()
            .next()
        && is_name(name)
    {
        parsed.assigned.insert(name.to_owned());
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
    while index < bytes.len() {
        if bytes[index] != b'$' {
            index += 1;
            continue;
        }
        match bytes.get(index + 1).copied() {
            Some(b'{') => {
                let Some(end) = line[index + 2..].find('}') else {
                    break;
                };
                let expansion = &line[index + 2..index + 2 + end];
                if let Some((name, defaulted)) = braced_name(expansion) {
                    if defaulted {
                        parsed.defaulted.insert(name);
                    } else {
                        parsed.referenced.insert(name);
                    }
                }
                index += 2 + end + 1;
            }
            Some(b'(') | Some(b'\'') | Some(b'"') => {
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
            _ => index += 2,
        }
    }
}

fn braced_name(expansion: &str) -> Option<(String, bool)> {
    let mut text = expansion.trim();
    for prefix in ['#', '!'] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest;
            break;
        }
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
    if let Some(tail) = rest.strip_prefix('[')
        && let Some(close) = tail.find(']')
    {
        rest = &tail[close + 1..];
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
    Some((name, defaulted))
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
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b'-')
            {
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

fn is_environment_name(name: &str) -> bool {
    name.chars().all(|character| {
        character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
    })
}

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

#[cfg(test)]
mod tests {
    use super::*;

    /// The real release script is the one the release/away paths run. Its `PROOF_ARGS` is
    /// non-empty today, but the rehearsal check cannot prove that statically; bash 3.2 still
    /// rejects `${array[@]}` under `set -u` when the array is empty. This test is the
    /// red-first guard: it fails when a new unguarded empty array appears in the script.
    #[test]
    fn the_release_script_has_no_unguarded_bash32_array() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let script = read(&root.join("scripts/verify-release-gate.sh"), &root).expect("read");
        assert!(
            script.unguarded_arrays.is_empty(),
            "the rehearsal would report script.bash32 for {:?}",
            script.unguarded_arrays
        );
    }
}
