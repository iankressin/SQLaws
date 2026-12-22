use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::{fs, str};

use ls_types::{InitializeParams, Uri};
use serde::Deserialize;
use sqlws_frontend::{Dialect, FrontendError, SchemaSpec, parse_schema_toml};

const SCHEMA_LIMIT: usize = 64 * 1024 * 1024;

pub(crate) fn read_limited(reader: impl Read, limit: usize) -> Result<Vec<u8>, ErrorKind> {
    let mut bytes = Vec::new();
    let count = u64::try_from(limit.saturating_add(1)).map_err(|_| ErrorKind::FileTooLarge)?;
    reader.take(count).read_to_end(&mut bytes).map_err(|error| error.kind())?;
    if bytes.len() > limit {
        return Err(ErrorKind::FileTooLarge);
    }
    Ok(bytes)
}

fn read_file(path: &Path, limit: usize) -> Result<Vec<u8>, ErrorKind> {
    let validate = |metadata: fs::Metadata| {
        if !metadata.is_file() {
            return Err(ErrorKind::InvalidInput);
        }
        if metadata.len() > u64::try_from(limit).map_err(|_| ErrorKind::FileTooLarge)? {
            return Err(ErrorKind::FileTooLarge);
        }
        Ok(())
    };
    validate(fs::metadata(path).map_err(|error| error.kind())?)?;
    let file = fs::File::open(path).map_err(|error| error.kind())?;
    validate(file.metadata().map_err(|error| error.kind())?)?;
    read_limited(file, limit)
}

pub(crate) fn read_query(path: &Path, buffer_len: usize) -> Result<String, ErrorKind> {
    let bytes = read_file(path, buffer_len.saturating_mul(2))?;
    String::from_utf8(bytes).map_err(|_| ErrorKind::InvalidData)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Options {
    schema_path: Option<PathBuf>,
    sqlws_path: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Initialization {
    root_uri: Option<Uri>,
    #[serde(rename = "initializationOptions")]
    options: Option<Options>,
    #[serde(flatten)]
    pub(crate) params: InitializeParams,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Workspace {
    folders: Vec<PathBuf>,
    root: Option<PathBuf>,
    options: Options,
}

pub(crate) fn file_path(uri: &Uri) -> Option<PathBuf> {
    if !uri.scheme().as_str().eq_ignore_ascii_case("file") {
        return None;
    }
    let path = uri.to_file_path()?;
    path.is_absolute().then(|| path.into_owned())
}

impl Workspace {
    pub(crate) fn new(init: Initialization) -> Self {
        let workspace_folders = init.params.workspace_folders.into_iter().flatten();
        let folders = workspace_folders.filter_map(|folder| file_path(&folder.uri)).collect();
        let root = init.root_uri.as_ref().and_then(file_path);
        Self { folders, root, options: init.options.unwrap_or_default() }
    }

    pub(crate) fn sqlws_path(&self) -> Option<&Path> {
        self.options.sqlws_path.as_deref()
    }

    pub(crate) fn schema_for(&self, query: &Path) -> PathBuf {
        let configured = self.options.schema_path.as_deref();
        let root = self
            .folders
            .iter()
            .filter(|dir| query.starts_with(dir))
            .max_by_key(|dir| dir.components().count())
            .or_else(|| {
                self.root.as_ref().filter(|dir| configured.is_some() || query.starts_with(dir))
            })
            .map_or_else(|| query.parent().unwrap_or(query), PathBuf::as_path);
        resolve(query, root, configured).unwrap_or_else(|| root.join("schema.toml"))
    }
}

pub(crate) fn resolve(query: &Path, root: &Path, configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured {
        return Some(root.join(path));
    }
    query
        .parent()?
        .ancestors()
        .take_while(|dir| dir.starts_with(root))
        .map(|dir| dir.join("schema.toml"))
        .find(|path| path.try_exists().unwrap_or(true))
}

#[derive(Debug)]
pub(crate) enum SchemaState {
    Missing(PathBuf),
    Unreadable(PathBuf, ErrorKind),
    Invalid(PathBuf, FrontendError),
    Ready(SchemaSpec),
}

impl SchemaState {
    pub(crate) fn dialect(&self) -> Dialect {
        match self {
            Self::Ready(schema) => schema.dialect(),
            Self::Missing(_) | Self::Unreadable(..) | Self::Invalid(..) => Dialect::default(),
        }
    }

    fn parse(path: &Path, contents: &Result<Vec<u8>, ErrorKind>) -> Self {
        let text = match contents {
            Err(ErrorKind::NotFound) => return Self::Missing(path.to_owned()),
            Err(kind) => return Self::Unreadable(path.to_owned(), *kind),
            Ok(bytes) => str::from_utf8(bytes),
        };
        let Ok(text) = text else {
            return Self::Unreadable(path.to_owned(), ErrorKind::InvalidData);
        };
        match parse_schema_toml(text) {
            Ok(schema) => Self::Ready(schema),
            Err(error) => Self::Invalid(path.to_owned(), error),
        }
    }
}

#[derive(Debug)]
struct Snapshot {
    contents: Result<Vec<u8>, ErrorKind>,
    state: SchemaState,
}

pub(crate) type SchemaFiles = BTreeMap<PathBuf, Result<Vec<u8>, ErrorKind>>;

pub(crate) fn read_schemas(paths: BTreeSet<&Path>) -> SchemaFiles {
    paths.into_iter().map(|path| (path.to_owned(), read_file(path, SCHEMA_LIMIT))).collect()
}

#[derive(Debug, Default)]
pub(crate) struct Schemas(BTreeMap<PathBuf, Snapshot>);

impl Schemas {
    pub(crate) fn refresh(&mut self, files: SchemaFiles, poll: bool) -> BTreeSet<PathBuf> {
        if poll {
            self.0.retain(|path, _| files.contains_key(path));
        }
        let mut changed = BTreeSet::new();
        for (path, contents) in files {
            if self.0.get(&path).is_some_and(|old| old.contents == contents) {
                continue;
            }
            let state = SchemaState::parse(&path, &contents);
            self.0.insert(path.clone(), Snapshot { contents, state });
            changed.insert(path);
        }
        changed
    }

    pub(crate) fn get(&self, path: &Path) -> Option<&SchemaState> {
        self.0.get(path).map(|snapshot| &snapshot.state)
    }

    pub(crate) fn contents(&self, path: &Path) -> Option<&[u8]> {
        self.0.get(path)?.contents.as_deref().ok()
    }
}
