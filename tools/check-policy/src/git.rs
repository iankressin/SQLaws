use std::collections::BTreeSet;
use std::env;
use std::io;
use std::path::Path;
use std::process::Command;

#[derive(Debug)]
pub(crate) struct Diff {
    pub(crate) base: String,
    pub(crate) changed: BTreeSet<String>,
    pub(crate) files: BTreeSet<String>,
    pub(crate) original: BTreeSet<String>,
}

impl Diff {
    pub(crate) fn read(requested: &str) -> io::Result<Self> {
        let root = git(&["rev-parse", "--show-toplevel"])?;
        env::set_current_dir(root.trim())?;
        let reference = resolve_base(requested)?;
        let base = git(&["merge-base", &reference, "HEAD"]).map_err(|error| {
            io::Error::other(format!("cannot find the merge base. Fetch the PR history. {error}"))
        })?;
        let base = base.trim().to_owned();
        let original = paths(&["ls-tree", "-r", "--name-only", "-z", &base])?;
        let mut changed = paths(&["diff", "--name-only", "--no-renames", "-z", &base, "--"])?;
        let mut files = paths(&["ls-files", "--cached", "-z"])?;
        let untracked = paths(&["ls-files", "--others", "--exclude-standard", "-z"])?;
        changed.extend(untracked.iter().cloned());
        files.extend(untracked);
        files.retain(|name| Path::new(name).exists());
        Ok(Self { base, changed, files, original })
    }

    pub(crate) fn before(&self, path: &str) -> io::Result<String> {
        if !self.original.contains(path) {
            return Ok(String::new());
        }
        git(&["show", &format!("{}:{path}", self.base)])
    }
}

fn resolve_base(requested: &str) -> io::Result<String> {
    let revision = |name: &str| {
        git(&["rev-parse", "--verify", "--end-of-options", &format!("{name}^{{commit}}")])
            .map(|sha| sha.trim().to_owned())
    };
    let branch_base = || {
        let name = git(&["branch", "--show-current"]).ok()?;
        let key = format!("branch.{}.gh-merge-base", name.trim());
        git(&["config", "--get", &key]).ok().map(|s| s.trim().to_owned())
    };
    let explicit = (!requested.is_empty()).then(|| requested.to_owned());
    if let Some(name) = explicit.or_else(branch_base) {
        return revision(&name).map_err(|error| {
            io::Error::other(format!(
                "cannot resolve policy base {name:?}. Fetch it first. {error}"
            ))
        });
    }
    revision("refs/remotes/origin/main").or_else(|_| revision("refs/heads/main")).map_err(|_| {
        io::Error::other("no main branch found. Fetch it or set SQLWS_POLICY_BASE to the PR base.")
    })
}

fn paths(args: &[&str]) -> io::Result<BTreeSet<String>> {
    Ok(git(args)?.split_terminator('\0').map(str::to_owned).collect())
}

fn git(args: &[&str]) -> io::Result<String> {
    let output = Command::new("git").args(args).output()?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(format!("git {} failed. {}", args.join(" "), message.trim())));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}
