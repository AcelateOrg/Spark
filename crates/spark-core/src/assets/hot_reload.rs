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

    fn refresh_document_file(&mut self, path: &Path) -> Result<Vec<MeshId>, String> {
        let relative = self.relative(path);
        let mut fresh = Self { root: self.root.clone(), confine: self.confine, asset_memory_limit: self.asset_memory_limit, ..Self::new() };
        let texture = self.texture_paths.get(path).copied().map(|id| fresh.load_texture(&relative).map(|_| id)).transpose()?;
        let cube = self.cubemap_paths.get(path).copied().map(|id| fresh.load_cubemap(&relative).map(|_| id)).transpose()?;
        if let Some(&id) = self.shader_paths.get(path) {
            let code = crate::vfs::read_string(&self.resolve(&relative)?)?;
            self.shaders[id.0 as usize].recompile(&code)?;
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
                    self.mesh_versions[slot.0 as usize] += 1;
                }
                self.mesh_edits += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_cache_only_changes_add_and_remove_mips_without_replacing_the_handle() {
        let root = std::env::temp_dir().join(format!("spark-assets-cache-refresh-{}", std::process::id()));
        let path = root.join("assets/face.v2.png");
        let cache = texture_import::cache_path(&root, &path).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        let image = ImageData::new(4, 4, vec![255; 4 * 4 * 4]);
        let png = image.encode_png().unwrap();
        std::fs::write(&path, &png).unwrap();
        let mut assets = Assets { root: root.clone(), ..Assets::new() };
        let id = assets.load_texture("assets/face.v2.png").unwrap();
        let uid = assets.texture_uid(id);
        assert!(assets.texture_mips(id).is_none());

        std::fs::write(&cache, texture_import::compile(&png, image, texture_import::Format::None, None)).unwrap();
        let (_, errors) = assets.refresh_document_files(&[cache.clone()].into());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(assets.load_texture("assets/face.v2.png").unwrap(), id);
        assert_ne!(assets.texture_uid(id), uid);
        assert!(assets.texture_mips(id).is_some());

        let edits = assets.texture_edits();
        let (_, errors) = assets.refresh_document_files(&[path, cache.clone()].into());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(assets.texture_edits(), edits + 1, "source and cache must refresh only once");

        std::fs::remove_file(&cache).unwrap();
        let (_, errors) = assets.refresh_document_files(&[cache].into());
        assert!(errors.is_empty(), "{errors:?}");
        assert!(assets.texture_mips(id).is_none());
        assert_eq!(assets.load_texture("assets/face.v2.png").unwrap(), id);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn model_dependencies_refresh_meshes_without_invalidating_handles() {
        const MODEL: &str = r#"{
          "asset":{"version":"2.0"},
          "buffers":[{"uri":"tri.bin","byteLength":36}],
          "bufferViews":[{"buffer":0,"byteLength":36}],
          "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
          "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
          "nodes":[{"name":"piece","mesh":0}],"scene":0,"scenes":[{"nodes":[0]}]
        }"#;
        let root = std::env::temp_dir().join(format!("spark-assets-model-refresh-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let model_path = root.join("tri.gltf");
        let data_path = root.join("tri.bin");
        let write_vertices = |x: f32| {
            let bytes: Vec<u8> = [0.0, 0.0, 0.0, x, 0.0, 0.0, 0.0, 1.0, 0.0].into_iter().flat_map(f32::to_le_bytes).collect();
            std::fs::write(&data_path, bytes).unwrap();
        };
        std::fs::write(&model_path, MODEL).unwrap();
        write_vertices(1.0);
        let mut assets = Assets { root: root.clone(), ..Assets::new() };
        let id = assets.load_model("tri.gltf").unwrap();
        let recipe = assets.mesh_source(assets.model(id).unwrap().mesh_ids().next().unwrap()).clone();
        let mesh = recipe.resolve(&mut assets).unwrap();
        assert_eq!(assets.mesh_bounds(mesh).max.x, 1.0);

        write_vertices(2.0);
        let (updated, errors) = assets.refresh_document_files(&[data_path].into());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(updated, HashSet::from([mesh]));
        assert_eq!(assets.mesh_bounds(mesh).max.x, 2.0);
        assert_eq!(recipe.resolve(&mut assets).unwrap(), mesh);
        assert_eq!(assets.mesh_count(), 1);

        let cache = crate::model_import::cache_path(&root, &model_path).unwrap();
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, crate::model_import::compile(&model_path, MODEL.as_bytes(), None).unwrap()).unwrap();
        let version = assets.mesh_version(mesh);
        let (updated, errors) = assets.refresh_document_files(&[cache].into());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(updated, HashSet::from([mesh]));
        assert_eq!(assets.mesh_version(mesh), version + 1);
        assert_eq!(recipe.resolve(&mut assets).unwrap(), mesh);
        assert_eq!(assets.load_model("tri.gltf").unwrap(), id);

        std::fs::write(&model_path, MODEL.replace("piece", "renamed")).unwrap();
        let (updated, errors) = assets.refresh_document_files(&[model_path].into());
        assert!(updated.is_empty() && errors.len() == 1 && errors[0].contains("no mesh node 'piece'"), "{errors:?}");
        assert_eq!(assets.load_model("tri.gltf").unwrap(), id);
        assert_eq!(assets.mesh_bounds(mesh).max.x, 2.0);
        let _ = std::fs::remove_dir_all(root);
    }
}
