use crate::atomicfile;
use serde::Serialize;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(super) fn destination(path: &Path, inputs: [&Path; 2]) -> Result<PathBuf, String> {
    let path = atomicfile::report_path(path).map_err(write_error)?;
    // The writer can create a missing directory before traversing "..".
    for parent_step in path.ancestors().filter(|part| part.ends_with("..")) {
        parent_step.metadata().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                "cannot write diff.json: parent traversal crosses a missing directory".into()
            } else {
                write_error(error)
            }
        })?;
    }
    if overlaps(&path, inputs).map_err(write_error)? {
        return Err("diff.json destination overlaps an input report".into());
    }
    Ok(path)
}

fn overlaps(output: &Path, inputs: [&Path; 2]) -> io::Result<bool> {
    let output = match output.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if inputs.contains(&output.as_path()) {
        return Ok(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let output = output.metadata()?;
        for input in inputs {
            let input = input.metadata()?;
            if (input.dev(), input.ino()) == (output.dev(), output.ino()) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) fn write_error(error: io::Error) -> String {
    format!("cannot write diff.json: {error}")
}

pub(super) fn encode(value: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(value)
        .map(|json| json + "\n")
        .map_err(|_| "cannot encode report JSON".into())
}

pub(super) fn print_json(value: &impl Serialize) -> Result<(), String> {
    write_stdout(&encode(value)?)
}

pub(super) fn write_stdout(text: &str) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|error| format!("cannot write stdout: {error}"))
}
