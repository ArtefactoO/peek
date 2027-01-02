use crate::{gitignore::GitIgnore, sources};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, FileType};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use tree_sitter::{Language, LanguageError, Tree};

pub struct Scan<'a> {
    pub root: &'a Path,
    ignore: Arc<GitIgnore>,
    dirs: RefCell<BTreeMap<PathBuf, Rc<[Entry]>>>,
    texts: RefCell<BTreeMap<PathBuf, Rc<ScannedFile>>>,
    bytes: Cell<usize>,
    nodes: Rc<Cell<usize>>,
}

struct Entry {
    name: OsString,
    kind: FileType,
}

impl<'a> Scan<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self {
            root,
            ignore: GitIgnore::for_root(root),
            dirs: RefCell::default(),
            texts: RefCell::default(),
            bytes: Cell::default(),
            nodes: Rc::default(),
        }
    }

    pub fn refresh_after_write(&mut self) {
        // A write can change directory listings and invalidate alternate spellings of a path.
        *self = Self::new(self.root);
    }

    pub fn paths(&self, base: &Path) -> Vec<PathBuf> {
        self.paths_with_links(base, false)
    }

    pub fn paths_with_links(&self, base: &Path, include_links: bool) -> Vec<PathBuf> {
        if !sources::safe_base(self.root, base) {
            return Vec::new();
        }
        let Ok(kind) = fs::symlink_metadata(base).map(|meta| meta.file_type()) else {
            return Vec::new();
        };
        let mut files = Vec::new();
        self.visit(base, kind, true, include_links, &mut files);
        files
    }

    fn visit(
        &self,
        path: &Path,
        kind: FileType,
        is_base: bool,
        include_links: bool,
        files: &mut Vec<PathBuf>,
    ) {
        if (kind.is_dir() && !is_base && sources::hard_skip(path.file_name()))
            || self.ignore.is_ignored_path(self.root, path)
        {
            return;
        }
        if kind.is_file() || include_links && kind.is_symlink() && path.is_file() {
            files.push(path.to_owned());
        } else if kind.is_dir() {
            let Some(entries) = self.entries(path) else {
                return;
            };
            for entry in entries.iter() {
                self.visit(
                    &path.join(&entry.name),
                    entry.kind,
                    false,
                    include_links,
                    files,
                );
            }
        }
    }

    fn entries(&self, path: &Path) -> Option<Rc<[Entry]>> {
        if let Some(entries) = self.dirs.borrow().get(path) {
            return Some(entries.clone());
        }
        let mut entries = Vec::new();
        let mut complete = true;
        for entry in fs::read_dir(path).ok()? {
            match entry.and_then(|entry| Ok((entry.file_name(), entry.file_type()?))) {
                Ok((name, kind)) => entries.push(Entry { name, kind }),
                Err(_) => complete = false,
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let entries = Rc::<[Entry]>::from(entries);
        if complete {
            self.dirs
                .borrow_mut()
                .insert(path.to_owned(), entries.clone());
        }
        Some(entries)
    }

    pub fn root_dirs(&self) -> impl Iterator<Item = String> {
        self.entries(self.root).into_iter().flat_map(|entries| {
            entries
                .iter()
                .filter(|entry| entry.kind.is_dir())
                .map(|entry| entry.name.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        })
    }

    pub fn files(&self, dirs: &[String]) -> BTreeSet<String> {
        sources::include_paths(self.root, dirs)
            .into_iter()
            .flat_map(|dir| self.paths(&self.root.join(dir)))
            .filter_map(|path| {
                let rel = path.strip_prefix(self.root).ok()?.to_str()?;
                Some(rel.replace(std::path::MAIN_SEPARATOR, "/"))
            })
            .collect()
    }

    pub fn safe_read(&self, name: &str) -> io::Result<Rc<ScannedFile>> {
        let path = self.root.join(name);
        if let Some(file) = self.texts.borrow().get(&path) {
            return Ok(file.clone());
        }
        let text = crate::policy::read_text(self.root, name)?;
        Ok(self.remember(path, text))
    }

    pub fn read(&self, path: &Path) -> io::Result<Rc<ScannedFile>> {
        // A trailing separator or dot requires a directory, even when Path compares it
        // equal to an ordinary file. Let the original open report the OS error.
        let last = path
            .as_os_str()
            .as_encoded_bytes()
            .rsplit(|byte| std::path::is_separator(char::from(*byte)))
            .next();
        if !matches!(last, Some(b"" | b".")) {
            if let Some(file) = self.texts.borrow().get(path) {
                return Ok(file.clone());
            }
            if let Some(name) = path.strip_prefix(self.root).ok().and_then(Path::to_str) {
                match self.safe_read(name) {
                    Ok(file) => return Ok(file),
                    Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                        return Err(io::Error::new(
                            err.kind(),
                            "stream did not contain valid UTF-8",
                        ));
                    }
                    Err(_) => {}
                }
            }
        }

        // Legacy readers may accept paths that the secure UI reader must reject.
        let text = fs::read_to_string(path)?;
        Ok(Rc::new(ScannedFile::new(text, None)))
    }

    fn remember(&self, path: PathBuf, text: String) -> Rc<ScannedFile> {
        // Keep memory bounded by both text size and syntax size, including trees
        // with many tiny nodes. Files beyond the budget still get checked.
        let size = self.bytes.get().saturating_add(text.capacity().max(256));
        let retain = size <= 16 * 1024 * 1024;
        let file = Rc::new(ScannedFile::new(text, retain.then(|| self.nodes.clone())));
        if retain {
            self.bytes.set(size);
            self.texts.borrow_mut().insert(path, file.clone());
        }
        file
    }
}

pub struct ScannedFile {
    pub text: String,
    trees: RefCell<Vec<(Language, Rc<Tree>)>>,
    nodes: Option<Rc<Cell<usize>>>,
}

impl ScannedFile {
    pub(crate) fn new(text: String, nodes: Option<Rc<Cell<usize>>>) -> Self {
        Self {
            text,
            trees: RefCell::default(),
            nodes,
        }
    }

    pub fn source(&self, extension: &str) -> Option<sources::Source> {
        let tree = self.tree(sources::language(extension)?).ok()??;
        Some(sources::Source::from_tree(tree, &self.text))
    }

    pub fn tree(&self, grammar: Language) -> Result<Option<Rc<Tree>>, LanguageError> {
        if let Some((_, tree)) = self
            .trees
            .borrow()
            .iter()
            .find(|(lang, _)| *lang == grammar)
        {
            return Ok(Some(tree.clone()));
        }
        let Some(tree) = sources::parse_tree(grammar.clone(), &self.text)? else {
            return Ok(None);
        };
        if let Some(nodes) = &self.nodes {
            let count = nodes
                .get()
                .saturating_add(tree.root_node().descendant_count());
            if count <= 1_000_000 {
                nodes.set(count);
                self.trees.borrow_mut().push((grammar, tree.clone()));
            }
        }
        Ok(Some(tree))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuses_directory_text_and_grammar_until_a_project_write() {
        let root = std::env::temp_dir().join(format!("peek-scan-{}", std::process::id()));
        fs::create_dir_all(root.join("src/a")).unwrap();
        fs::create_dir_all(root.join("src/b")).unwrap();
        fs::create_dir_all(root.join("src/vendor")).unwrap();
        fs::write(root.join("src/a/view.tsx"), "export const A = <div />;").unwrap();
        fs::write(root.join("src/b/view.tsx"), "export const B = <span />;").unwrap();
        fs::write(root.join("src/vendor/view.tsx"), "export const V = 0;").unwrap();
        let mut scan = Scan::new(&root);
        let a = root.join("src/a");
        assert_eq!(scan.paths(&a).len(), 1);
        let entries = scan.entries(&a).unwrap();
        assert_eq!(scan.paths(&root).len(), 2);
        assert!(Rc::ptr_eq(&entries, &scan.entries(&a).unwrap()));
        // The index accepts literal roots while policy lists may normalize them.
        let dotted = a.join(".");
        let expected = dotted.join("view.tsx");
        assert_eq!(scan.paths(&dotted)[0].as_os_str(), expected.as_os_str());

        assert_eq!(scan.paths(&root.join("src/vendor")).len(), 1);
        assert!(scan.paths(&root.join("missing")).is_empty());

        let a = scan.read(&a.join("view.tsx")).unwrap();
        assert!(Rc::ptr_eq(&a, &scan.safe_read("src/a/view.tsx").unwrap()));
        let b = scan.safe_read("src/b/view.tsx").unwrap();
        assert_ne!(a.text, b.text);
        let tsx = sources::language("tsx").unwrap();
        let tree = a.tree(tsx.clone()).unwrap().unwrap();
        assert!(Rc::ptr_eq(&tree, &a.tree(tsx.clone()).unwrap().unwrap()));
        let ts = a.tree(sources::language("ts").unwrap()).unwrap().unwrap();
        assert!(!Rc::ptr_eq(&tree, &ts));
        assert!(ts.root_node().has_error());

        let changed = Path::new("src/a/view.tsx");
        crate::atomicfile::write_project(
            &root,
            changed,
            b"export const Updated = 1;",
            crate::atomicfile::WriteMode::Unconditional,
        )
        .unwrap();
        scan.refresh_after_write();
        let updated = scan.safe_read("src/a/view.tsx").unwrap();
        assert!(!Rc::ptr_eq(&tree, &updated.tree(tsx).unwrap().unwrap()));
        assert_eq!(b.text, scan.safe_read("src/b/view.tsx").unwrap().text);

        let created = Path::new("src/generated/new.ts");
        assert!(scan.safe_read(created.to_str().unwrap()).is_err());
        crate::atomicfile::write_project(
            &root,
            created,
            b"export const New = 2;",
            crate::atomicfile::WriteMode::IfAbsent,
        )
        .unwrap();
        scan.refresh_after_write();
        assert!(scan.paths(&root).contains(&root.join(created)));
        assert!(scan.safe_read(created.to_str().unwrap()).is_ok());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn legacy_read_preserves_directory_requirement_on_cache_hit_and_miss() {
        let root = std::env::temp_dir().join(format!("peek-scan-directory-{}", std::process::id()));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/value.ts"), "export const A = 1;").unwrap();
        let scan = Scan::new(&root);
        for warm in [false, true] {
            for suffix in ["/", "/."] {
                let path = root.join(format!("src/value.ts{suffix}"));
                let expected = fs::read_to_string(&path).unwrap_err();
                let actual = scan.read(&path).err().unwrap();
                assert_eq!(
                    expected.raw_os_error(),
                    actual.raw_os_error(),
                    "warm={warm}"
                );
            }
            let file = scan.read(&root.join("src/./value.ts")).unwrap();
            assert!(Rc::ptr_eq(&file, &scan.safe_read("src/value.ts").unwrap()));
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn legacy_symlink_read_does_not_authorize_a_safe_read() {
        let root = std::env::temp_dir().join(format!("peek-scan-link-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("original.ts"), "export const A = 1;").unwrap();
        std::os::unix::fs::symlink("original.ts", root.join("alias.ts")).unwrap();
        let scan = Scan::new(&root);
        assert_eq!(scan.paths(&root), [root.join("original.ts")]);
        assert_eq!(scan.paths_with_links(&root, true).len(), 2);
        assert!(scan.read(&root.join("alias.ts")).is_ok());
        assert!(scan.safe_read("alias.ts").is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
