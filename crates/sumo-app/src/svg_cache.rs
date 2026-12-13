//! Bounded 8 MiB LRU SVG rasterization cache powered by `gdk_pixbuf::PixbufLoader` (`librsvg`).

use std::collections::HashMap;
use std::hash::Hash;

use gtk4::gdk;
use gtk4::gdk::prelude::TextureExt;
use gtk4::gdk_pixbuf;
use gtk4::gdk_pixbuf::prelude::PixbufLoaderExt;
use sumo_core::legend::svg_sanitizer::sanitize_svg;

/// Hard upper memory budget for cached rasterized SVG textures (8 MiB).
pub const MAX_CACHE_BYTES: usize = 8 * 1024 * 1024;

struct LruNode<K, V> {
    key: K,
    value: V,
    bytes: usize,
    prev: Option<usize>,
    next: Option<usize>,
}

/// Pure, headless-testable LRU cache enforcing a strict total byte budget.
pub struct ByteBudgetLru<K, V> {
    max_bytes: usize,
    current_bytes: usize,
    map: HashMap<K, usize>,
    nodes: Vec<Option<LruNode<K, V>>>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl<K, V> ByteBudgetLru<K, V>
where
    K: Eq + Hash + Clone,
{
    /// Creates an empty LRU cache capped at `max_bytes`.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            current_bytes: 0,
            map: HashMap::new(),
            nodes: Vec::new(),
            free: Vec::new(),
            head: None,
            tail: None,
        }
    }

    /// Maximum allowed cached byte budget.
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Current sum of cached entry sizes in bytes.
    pub const fn current_bytes(&self) -> usize {
        self.current_bytes
    }

    /// Number of entries currently cached.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Returns `true` when no entries are cached.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Drops all cached entries and resets tracked byte usage to zero.
    pub fn clear(&mut self) {
        self.map.clear();
        self.nodes.clear();
        self.free.clear();
        self.head = None;
        self.tail = None;
        self.current_bytes = 0;
    }

    /// Looks up `key` without modifying recency order.
    pub fn peek(&self, key: &K) -> Option<&V> {
        let &idx = self.map.get(key)?;
        self.nodes.get(idx)?.as_ref().map(|n| &n.value)
    }

    /// Looks up `key`, promoting it to most-recently-used when found.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let idx = *self.map.get(key)?;
        self.move_to_front(idx);
        self.nodes.get(idx)?.as_ref().map(|n| &n.value)
    }

    /// Inserts or updates `key` with byte cost `bytes`, evicting oldest entries to stay `<= max_bytes`.
    ///
    /// Returns `false` if `bytes > max_bytes` (the entry is not stored; existing `key` if any is removed).
    pub fn insert(&mut self, key: K, value: V, bytes: usize) -> bool {
        if let Some(&existing_idx) = self.map.get(&key) {
            self.remove_index(existing_idx);
        }

        if self.max_bytes == 0 || bytes > self.max_bytes {
            return false;
        }

        while self.current_bytes.saturating_add(bytes) > self.max_bytes {
            if !self.evict_oldest() {
                break;
            }
        }

        let idx = if let Some(slot) = self.free.pop() {
            self.nodes[slot] = Some(LruNode {
                key: key.clone(),
                value,
                bytes,
                prev: None,
                next: None,
            });
            slot
        } else {
            let slot = self.nodes.len();
            self.nodes.push(Some(LruNode {
                key: key.clone(),
                value,
                bytes,
                prev: None,
                next: None,
            }));
            slot
        };

        self.attach_front(idx);
        self.map.insert(key, idx);
        self.current_bytes = self.current_bytes.saturating_add(bytes);
        true
    }

    fn evict_oldest(&mut self) -> bool {
        let Some(tail_idx) = self.tail else {
            return false;
        };
        self.remove_index(tail_idx);
        true
    }

    fn remove_index(&mut self, idx: usize) {
        self.detach(idx);
        if let Some(node) = self.nodes[idx].take() {
            self.map.remove(&node.key);
            self.current_bytes = self.current_bytes.saturating_sub(node.bytes);
            self.free.push(idx);
        }
    }

    fn move_to_front(&mut self, idx: usize) {
        if self.head == Some(idx) {
            return;
        }
        self.detach(idx);
        self.attach_front(idx);
    }

    fn detach(&mut self, idx: usize) {
        let (prev, next) = match self.nodes.get(idx).and_then(|n| n.as_ref()) {
            Some(node) => (node.prev, node.next),
            None => return,
        };

        if let Some(prev_idx) = prev {
            if let Some(prev_node) = self.nodes.get_mut(prev_idx).and_then(|n| n.as_mut()) {
                prev_node.next = next;
            }
        } else {
            self.head = next;
        }

        if let Some(next_idx) = next {
            if let Some(next_node) = self.nodes.get_mut(next_idx).and_then(|n| n.as_mut()) {
                next_node.prev = prev;
            }
        } else {
            self.tail = prev;
        }

        if let Some(node) = self.nodes.get_mut(idx).and_then(|n| n.as_mut()) {
            node.prev = None;
            node.next = None;
        }
    }

    fn attach_front(&mut self, idx: usize) {
        let old_head = self.head;
        if let Some(node) = self.nodes.get_mut(idx).and_then(|n| n.as_mut()) {
            node.prev = None;
            node.next = old_head;
        }
        if let Some(head_idx) = old_head {
            if let Some(head_node) = self.nodes.get_mut(head_idx).and_then(|n| n.as_mut()) {
                head_node.prev = Some(idx);
            }
        } else {
            self.tail = Some(idx);
        }
        self.head = Some(idx);
    }
}

/// Rasterizes raw SVG markup into a [`gdk_pixbuf::Pixbuf`] using `PixbufLoader` (`librsvg`).
///
/// Returns `None` without panicking on empty, zero-sized, or corrupted SVG payloads.
pub fn render_svg_to_pixbuf(svg: &str, width: i32, height: i32) -> Option<gdk_pixbuf::Pixbuf> {
    if width <= 0 || height <= 0 || svg.trim().is_empty() {
        return None;
    }

    let loader = gdk_pixbuf::PixbufLoader::with_mime_type("image/svg+xml").ok()?;
    loader.set_size(width, height);
    if loader.write(svg.as_bytes()).is_err() {
        let _ = loader.close();
        return None;
    }
    if loader.close().is_err() {
        return None;
    }
    loader.pixbuf()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SvgCacheKey {
    svg: String,
    width: i32,
    height: i32,
}

/// Bounded LRU cache storing rasterized [`gdk::Texture`] instances from sanitized SVG strings.
pub struct SvgTextureCache {
    inner: ByteBudgetLru<SvgCacheKey, gdk::Texture>,
}

impl Default for SvgTextureCache {
    fn default() -> Self {
        Self::new(MAX_CACHE_BYTES)
    }
}

impl SvgTextureCache {
    /// Creates a new SVG texture cache bounded by `max_bytes`.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            inner: ByteBudgetLru::new(max_bytes),
        }
    }

    /// Maximum allowed byte budget.
    pub const fn max_bytes(&self) -> usize {
        self.inner.max_bytes()
    }

    /// Current cached pixel buffer byte usage.
    pub const fn current_bytes(&self) -> usize {
        self.inner.current_bytes()
    }

    /// Number of cached textures.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Returns `true` when the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Clears all cached textures.
    pub fn clear(&mut self) {
        self.inner.clear();
    }

    /// Returns a cached [`gdk::Texture`] or safely sanitizes, rasterizes, and caches it.
    pub fn get_or_render(
        &mut self,
        key_svg: &str,
        width: i32,
        height: i32,
    ) -> Option<gdk::Texture> {
        if width <= 0 || height <= 0 || key_svg.trim().is_empty() {
            return None;
        }

        let cache_key = SvgCacheKey {
            svg: key_svg.to_string(),
            width,
            height,
        };
        if let Some(hit) = self.inner.get(&cache_key) {
            return Some(hit.clone());
        }

        let clean_svg = sanitize_svg(key_svg)?;
        let pixbuf = render_svg_to_pixbuf(&clean_svg, width, height)?;
        let texture = gdk::Texture::for_pixbuf(&pixbuf);

        let tex_w = usize::try_from(texture.width().max(1)).unwrap_or(1);
        let tex_h = usize::try_from(texture.height().max(1)).unwrap_or(1);
        let byte_cost = tex_w.saturating_mul(tex_h).saturating_mul(4);

        let _ = self.inner.insert(cache_key, texture.clone(), byte_cost);
        Some(texture)
    }
}
