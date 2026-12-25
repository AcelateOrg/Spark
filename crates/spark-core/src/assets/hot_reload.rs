//! Reloading document assets without changing handles held by live objects or undo commands.

use std::collections::{BTreeSet, HashSet};

use super::*;

impl Assets {
    /// Refreshes changed textures, cubemaps, shaders and model recipes for an editor document. Each file is staged
    /// before publication; an incompatible change leaves its current assets in use. Returns the meshes whose bounds
    /// changed, and errors to show to the user. This does not rebind an active game's model animations.
    pub fn refresh_document_files(&mut self, changes: &HashSet<PathBuf>) -> (HashSet<MeshId>, Vec<String>) {
        let mut paths = BTreeSet::new();
        paths.extend(changes.iter().filter(|path| self.uses_file(path)).cloned());
        // Re-importing with different compression or LOD settings writes only the cache. Refresh the original
        // asset, not the cache as a source, and deduplicate a simultaneous source + cache edit in the same batch.
        let import_root = self.root.join(texture_import::DIRECTORY);
        if changes.iter().any(|path| path.starts_with(&import_root)) {
            for source in self.texture_paths.keys() {
                if texture_import::runtime_cache_path(&self.root, source).is_some_and(|cache| changes.contains(&cache)) {
                    paths.insert(source.clone());
                }
            }
            for source in self.model_paths.keys() {
                if crate::model_import::runtime_cache_path(&self.root, source).is_some_and(|cache| changes.contains(&cache)) {
                    paths.insert(source.clone());
                }
            }
        }
        for (path, &id) in &self.model_paths {
            if let (Some(model), Some(parent)) = (self.model(id), path.parent())
                && model.dependencies.keys().any(|dependency| changes.contains(&parent.join(dependency)))
            {
                paths.insert(path.clone());
            }
        }
        for (path, &id) in &self.shader_paths {
            if self.shader(id).is_some_and(|s| s.includes.iter().any(|file| changes.contains(file))) {
                paths.insert(path.clone());
            }
        }
        let mut meshes = HashSet::new();
        let mut errors = Vec::new();
        for path in paths {
            match self.refresh_document_file(&path) {
                Ok(updated) => meshes.extend(updated),
                Err(e) => errors.push(format!("{}: {e} (keeping the previous asset)", self.relative(&path))),
            }
        }
        (meshes, errors)
    }

    /// Reads pictures (textures and cubemaps) again whose files changed while a game runs; their handles stay. Looks at
    /// `most` files per call and goes on from there with the next one, so a game with thousands of them does not stall.
    /// Returns the files read, and those that could not be (the previous picture stays).
    pub fn refresh_pictures(&mut self, from: &mut usize, most: usize) -> Vec<(PathBuf, Result<(), String>)> {
        let count = self.texture_paths.len() + self.cubemap_paths.len();
        if count == 0 {
            return Vec::new();
        }
        let start = *from % count;
        *from = start + most.min(count);
        let part = self.texture_paths.keys().chain(self.cubemap_paths.keys()).cycle().skip(start).take(most.min(count));
        // A file that is gone, or being replaced, keeps its picture.
        let changed: BTreeSet<PathBuf> =
            part.filter(|path| crate::vfs::modified(path).is_some() && !self.unchanged(path)).cloned().collect();
        changed
            .into_iter()
            .map(|path| {
                let result = self.refresh_document_file(&path).map(drop);
                if result.is_err() {
                    // Tried again when it is saved again.
                    self.stamp(&path);
                }
                (path, result)
            })
            .collect()
    }

    fn refresh_document_file(&mut self, path: &Path) -> Result<Vec<MeshId>, String> {
        let relative = self.relative(path);
        let mut fresh = Self { root: self.root.clone(), confine: self.confine, asset_memory_limit: self.asset_memory_limit, ..Self::new() };
        let texture = self.texture_paths.get(path).copied().map(|id| fresh.load_texture(&relative).map(|_| id)).transpose()?;
        let cube = self.cubemap_paths.get(path).copied().map(|id| fresh.load_cubemap(&relative).map(|_| id)).transpose()?;
        if let Some(&id) = self.shader_paths.get(path) {
            self.reload_shader(id, &self.resolve(&relative)?)?;
        }
        // Models are a different file type. Decode in their own asset arrays before remapping any handles.
        let meshes =
            if let Some(&id) = self.model_paths.get(path) { self.refresh_document_model(id, &relative, &mut fresh)? } else { Vec::new() };
        if let Some(id) = texture {
            let image = fresh.textures.pop().ok_or_else(|| "hot reload: missing decoded texture".to_string())?;
            self.replace_texture_image(id, image);
            self.texture_mips.remove(&id);
            if let Some(mips) = fresh.texture_mips.remove(&TextureId(0)) {
                self.texture_mips.insert(id, mips);
            }
            self.cache_stamps.insert(id, fresh.cache_stamps.get(&TextureId(0)).copied().flatten());
        }
        if let Some(id) = cube {
            let faces = fresh.cubemaps.pop().ok_or_else(|| "hot reload: missing decoded cubemap".to_string())?;
            self.cubemaps[id.0 as usize] = faces;
            self.cubemap_uids[id.0 as usize] = self.uid();
            // Cubemap bind groups cache the handle. The other GPU assets keep their data by UID.
            self.generation += 1;
        }
        self.stamp(path);
        Ok(meshes)
    }

    fn replace_texture_image(&mut self, id: TextureId, image: ImageData) {
        self.textures[id.0 as usize] = image;
        self.texture_uids[id.0 as usize] = self.uid();
        self.texture_edits += 1;
    }

    fn refresh_document_model(&mut self, id: ModelId, relative: &str, fresh: &mut Self) -> Result<Vec<MeshId>, String> {
        let decoded = fresh.load_model(relative)?;
        // Old mesh slots may be held by undo and by more than one recipe after a model starts sharing a primitive.
        let mut stable = vec![Vec::new(); fresh.meshes.len()];
        for (slot, source) in self.model_recipes(relative) {
            let decoded = source.resolve(fresh)?;
            stable[decoded.0 as usize].push(slot);
        }
        let existing = self.model(id).ok_or_else(|| "hot reload: model slot is empty".to_string())?;
        let mut spare: BTreeSet<_> = existing.mesh_ids().filter(|&mesh| self.mesh_source(mesh) == &MeshSource::RuntimeOnly).collect();
        let mut embedded = vec![None; fresh.textures.len()];
        for (key, &old_id) in self.embedded.iter().filter(|(key, _)| embedded_in(key, relative)) {
            let new_id = fresh.embedded.get(key).ok_or_else(|| format!("the new model no longer supplies '{key}'"))?;
            embedded[new_id.0 as usize] = Some(old_id);
        }

        // A merged primitive can occupy several stable slots. Charge every extra
        // live copy (including its optional fabric stream) before replacing anything.
        if self.asset_memory_limit.is_some() && stable.iter().any(|slots| slots.len() > 1) {
            let geometry = fresh
                .meshes
                .iter()
                .zip(&stable)
                .fold(0u64, |bytes, (mesh, slots)| bytes.saturating_add(mesh.bytes().saturating_mul(slots.len().max(1) as u64)));
            let model = fresh.model(decoded).ok_or("hot reload: missing decoded model")?;
            self.check_budget(&self.resolve(relative)?, model_payload(model, geometry, &fresh.textures))?;
        }

        // No more fallible work: refresh the existing slots and map the new model to the live asset arrays.
        let mut model = fresh
            .models
            .get_mut(decoded.0 as usize)
            .and_then(Option::take)
            .ok_or_else(|| "hot reload: missing decoded model".to_string())?;
        let mut mesh_ids = Vec::new();
        let mut updated = Vec::new();
        for ((mesh, source), mut slots) in std::mem::take(&mut fresh.meshes).into_iter().zip(fresh.mesh_sources.drain(..)).zip(stable) {
            if slots.is_empty() && source == MeshSource::RuntimeOnly {
                slots.extend(spare.pop_first());
            }
            if let Some((&first, aliases)) = slots.split_first() {
                for &alias in aliases {
                    self.meshes[alias.0 as usize] = mesh.clone();
                }
                self.meshes[first.0 as usize] = mesh;
                for &slot in &slots {
                    self.renew_mesh(slot.0 as usize);
                }
                updated.extend(slots);
                mesh_ids.push(first);
            } else {
                mesh_ids.push(self.add_prepared_mesh(mesh, source));
            }
        }
        for mesh in spare {
            self.drop_mesh(mesh);
        }
        let mut texture_ids = Vec::new();
        for (index, (image, slot)) in fresh.textures.drain(..).zip(embedded).enumerate() {
            let texture = if let Some(slot) = slot {
                self.replace_texture_image(slot, image);
                slot
            } else {
                let texture = self.add_texture(image);
                self.embedded.insert(format!("{relative}#{index}"), texture);
                texture
            };
            texture_ids.push(texture);
        }
        remap_model(&mut model, &mesh_ids, &texture_ids);
        self.models[id.0 as usize] = Some(model);
        Ok(updated)
    }
}
