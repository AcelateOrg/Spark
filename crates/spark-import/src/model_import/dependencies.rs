//! Verified source buffers used to recover optional vertex streams on a cache hit.
//! The caller owns the provider: export validation must use only the staged files.
use super::{BTreeMap, MAX_DECODED, Path, UNREAD_DEPENDENCY, external_model_path, fingerprint};
use std::rc::Rc;

type Hashes = BTreeMap<String, [u8; 32]>;
type ReadFile<'a> = dyn FnMut(&Path) -> Option<Vec<u8>> + 'a;

pub(super) struct Dependencies<'a> {
    path: &'a Path,
    read: &'a mut ReadFile<'a>,
    files: BTreeMap<String, Rc<Vec<u8>>>,
    buffers: BTreeMap<usize, Rc<Vec<u8>>>,
    retained: usize,
}

impl<'a> Dependencies<'a> {
    pub(super) fn new(path: &'a Path, read: &'a mut ReadFile<'a>) -> Self {
        Self { path, read, files: BTreeMap::new(), buffers: BTreeMap::new(), retained: 0 }
    }

    fn verified(&mut self, name: &str, hash: &[u8; 32]) -> Result<Vec<u8>, String> {
        if *hash == UNREAD_DEPENDENCY || spark_types::vfs::game_relative(name)? != name {
            return Err("invalid cached dependency".into());
        }
        let dir = self.path.parent().ok_or("missing model directory")?;
        let data = (self.read)(&dir.join(name)).ok_or_else(|| format!("missing cached dependency '{name}'"))?;
        if fingerprint(&data) != *hash {
            return Err(format!("changed cached dependency '{name}'"));
        }
        Ok(data)
    }

    /// Retain only the files needed by selected channels. Multiple views or even
    /// separate buffer indices naming the same file share one verified allocation.
    fn keep(&mut self, data: Vec<u8>) -> Result<Rc<Vec<u8>>, String> {
        self.retained = self.retained.saturating_add(data.len());
        if self.retained > MAX_DECODED {
            return Err("alternate UV source data exceeds the cache decode limit".into());
        }
        Ok(Rc::new(data))
    }

    fn view(&mut self, view: gltf::buffer::View<'_>, hashes: &Hashes) -> Result<(), String> {
        let buffer = view.buffer();
        let gltf::buffer::Source::Uri(uri) = buffer.source() else { return Ok(()) };
        let index = buffer.index();
        if self.buffers.contains_key(&index) {
            return Ok(());
        }
        let bytes = if uri.starts_with("data:") {
            self.keep(crate::model::decode_data_uri(uri)?)?
        } else {
            let path = external_model_path(uri).ok_or("invalid external UV buffer path")?;
            let name = path.to_string_lossy().replace('\\', "/");
            if let Some(data) = self.files.get(&name) {
                Rc::clone(data)
            } else {
                let hash = hashes.get(&name).ok_or("missing fingerprint for external UV buffer")?;
                let data = self.verified(&name, hash)?;
                let bytes = self.keep(data)?;
                self.files.insert(name, Rc::clone(&bytes));
                bytes
            }
        };
        self.buffers.insert(index, bytes);
        Ok(())
    }

    pub(super) fn prepare(&mut self, accessor: &gltf::Accessor<'_>, hashes: &Hashes) -> Result<(), String> {
        if let Some(view) = accessor.view() {
            self.view(view, hashes)?;
        }
        if let Some(sparse) = accessor.sparse() {
            self.view(sparse.indices().view(), hashes)?;
            self.view(sparse.values().view(), hashes)?;
        }
        Ok(())
    }

    pub(super) fn buffer<'b>(&'b self, buffer: gltf::Buffer<'_>, bin: Option<&'b [u8]>) -> Option<&'b [u8]> {
        match buffer.source() {
            gltf::buffer::Source::Bin => bin,
            gltf::buffer::Source::Uri(_) => self.buffers.get(&buffer.index()).map(|data| data.as_slice()),
        }
    }

    /// Images and other model dependencies are still mandatory, but need not be
    /// resident together. Never fetch a verified UV dependency a second time.
    pub(super) fn finish(mut self, hashes: &Hashes) -> Result<(), String> {
        for (name, hash) in hashes {
            if !self.files.contains_key(name) {
                self.verified(name, hash)?;
            }
        }
        Ok(())
    }
}
