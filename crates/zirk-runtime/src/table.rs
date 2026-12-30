//! The one layout of `Map` and `Set`: entries holding the key and the value
//! inline, once, in insertion order, beside an open-addressing index.
//!
//! # Hashing
//!
//! Aggregate and long keys are hashed with the standard library's keyed
//! SipHash, under a secret chosen for each process. Text and keys of up to two
//! words are hashed with folded multiplications under the same kind of secret,
//! which is far cheaper. Colliding keys cannot be computed in advance without
//! the secret; should insertion ever meet a probe sequence far longer than
//! chance produces, the table moves to SipHash for good.

use crate::short_copy::{copy_bytes, same_bytes};
use std::borrow::Cow;
use std::ffi::c_void;
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::ordered::{CollectionTextField, CompositeKey};

const WORD: usize = std::mem::size_of::<usize>();
/// An index slot that held an entry. No live slot has every bit set.
const REMOVED: u32 = u32::MAX;
/// Text of up to this many bytes is stored in the entry itself.
const INLINE_TEXT: usize = 16;
const TEXT_WORDS: usize = 4;
const NULL_TEXT: u64 = u64::MAX;
/// With at most half of the index used, chance does not come near this.
const LONG_PROBE: usize = 128;
/// Multiplier of the last step of the cheap hash.
const MIX: u64 = 0x9E37_79B9_7F4A_7C15;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum KeyKind {
    /// Keys compared and hashed by their bytes.
    Raw { size: usize },
    /// A `String` or `Char`, possibly null, held in NFC.
    Text,
    /// An aggregate with text fields.
    Composite,
}

#[derive(Clone, Copy)]
pub(crate) enum Key<'a> {
    Raw(&'a [u8]),
    Text(Option<&'a str>),
    Composite(&'a CompositeKey),
}

impl Key<'_> {
    /// The order rendering lists keys in. Both keys come from one table.
    pub(crate) fn order(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Raw(left), Self::Raw(right)) => left.cmp(right),
            (Self::Text(left), Self::Text(right)) => left.cmp(right),
            (Self::Composite(left), Self::Composite(right)) => {
                left.order_bytes().cmp(right.order_bytes())
            }
            _ => std::cmp::Ordering::Equal,
        }
    }
}

/// The key of one lookup, read from the caller's layout bytes.
pub(crate) enum Probe<'a> {
    Raw(&'a [u8]),
    Text(Option<Cow<'a, str>>),
    Composite(CompositeKey),
}

impl<'a> Probe<'a> {
    /// # Safety
    /// Text handles inside `bytes` must be live for `'a`.
    #[inline(always)]
    pub(crate) unsafe fn new(
        kind: KeyKind,
        bytes: &'a [u8],
        fields: &[CollectionTextField],
    ) -> Result<Self, ()> {
        Ok(match kind {
            KeyKind::Raw { .. } => Self::Raw(bytes),
            KeyKind::Text => Self::Text(unsafe { text_of(bytes) }),
            KeyKind::Composite => Self::Composite(composite_of(bytes, fields)?),
        })
    }

    #[inline]
    pub(crate) fn key(&self) -> Key<'_> {
        match self {
            Self::Raw(bytes) => Key::Raw(bytes),
            Self::Text(text) => Key::Text(text.as_deref()),
            Self::Composite(key) => Key::Composite(key),
        }
    }
}

/// Out of line, so that the other kinds of key pay nothing for this one.
#[inline(never)]
fn composite_of(bytes: &[u8], fields: &[CollectionTextField]) -> Result<CompositeKey, ()> {
    CompositeKey::from_bytes(bytes, fields)
}

/// The NFC content of the `String` a text key's layout holds. Text that is
/// already normalized is borrowed.
unsafe fn text_of<'a>(bytes: &[u8]) -> Option<Cow<'a, str>> {
    let pointer = if bytes.len() == WORD {
        bytes
    } else {
        if bytes.first().copied().unwrap_or(0) == 0 {
            return None;
        }
        bytes.get(WORD..WORD * 2)?
    };
    let handle = usize::from_ne_bytes(pointer.try_into().ok()?) as *mut c_void;
    if handle.is_null() {
        return None;
    }
    let string: &'a crate::string::ZirkString = unsafe { &*crate::string::payload_ptr(handle) };
    Some(unsafe { string.as_nfc() })
}

/// The key that `bytes` holds, when it is a `String` that needs no normalizing:
/// nearly every text key, found without what the other kinds need.
///
/// # Safety
/// As [`Probe::new`].
#[inline(always)]
pub(crate) unsafe fn plain_text<'a>(kind: KeyKind, bytes: &'a [u8]) -> Option<&'a str> {
    if kind != KeyKind::Text || bytes.len() != WORD {
        return None;
    }
    let handle = word_of(bytes) as usize as *mut c_void;
    if handle.is_null() {
        return None;
    }
    let string: &'a crate::string::ZirkString = unsafe { &*crate::string::payload_ptr(handle) };
    unsafe { string.known_nfc() }
}

pub(crate) struct Table {
    kind: KeyKind,
    key_words: usize,
    value_size: usize,
    /// Words per entry.
    stride: usize,
    /// Each used slot holds an entry number plus one in its low bits and bits
    /// of the key's hash in the rest. Its length is zero or a power of two.
    index: Vec<u32>,
    entries: Vec<u64>,
    /// Which entries were removed; empty until the first removal.
    removed: Vec<bool>,
    /// Entries stored, removed ones included.
    used: usize,
    live: usize,
    secret: RandomState,
    seeds: [u64; 2],
    keyed: bool,
    /// Keys are raw and values at most one word each, so both fit registers.
    word: bool,
    /// A word table with the cheap hash and no removed entry: the word paths
    /// apply.
    fast: bool,
    /// The entry the last lookup found, plus one. A `get` is often followed by
    /// a `set` of the same key, which then needs no second search. It is a
    /// hint, checked against the key; atomic because readers may share a table.
    last: AtomicU32,
}

impl Table {
    pub(crate) fn new(kind: KeyKind, value_size: usize) -> Self {
        let key_words = match kind {
            KeyKind::Raw { size } => size.div_ceil(8),
            KeyKind::Text => TEXT_WORDS,
            // The hash and the boxed key.
            KeyKind::Composite => 2,
        };
        let secret = RandomState::new();
        let seeds = [secret.hash_one(0_u8), secret.hash_one(1_u8) | 1];
        let keyed =
            !matches!(kind, KeyKind::Text) && !matches!(kind, KeyKind::Raw { size } if size <= 16);
        let word = matches!(
            kind,
            KeyKind::Raw {
                size: 1 | 2 | 4 | 8
            }
        ) && value_size <= 8;
        Self {
            word,
            fast: word,
            kind,
            key_words,
            value_size,
            stride: key_words + value_size.div_ceil(8),
            index: Vec::new(),
            entries: Vec::new(),
            removed: Vec::new(),
            used: 0,
            live: 0,
            secret,
            seeds,
            keyed,
            last: AtomicU32::new(0),
        }
    }

    /// A table with the same keys and values in the same order.
    pub(crate) fn duplicate(&self) -> Result<Self, ()> {
        let mut copy = Self::new(self.kind, self.value_size);
        for (key, value) in self.iter() {
            copy.insert(key, value)?;
        }
        Ok(copy)
    }

    /// The bytes of every value, for a caller that rewrites the references in
    /// them. The pointers hold until the table is next modified.
    pub(crate) fn value_pointers(&mut self) -> Vec<*mut u8> {
        let (used, stride, key_words) = (self.used, self.stride, self.key_words);
        let live: Vec<usize> = (0..used).filter(|&entry| self.is_live(entry)).collect();
        let words = self.entries.as_mut_ptr();
        live.into_iter()
            .map(|entry| unsafe { words.add(entry * stride + key_words).cast() })
            .collect()
    }

    pub(crate) fn kind(&self) -> KeyKind {
        self.kind
    }

    pub(crate) fn len(&self) -> usize {
        self.live
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.live == 0
    }

    #[inline(always)]
    fn hash(&self, key: Key<'_>) -> u64 {
        match key {
            // The common integer key, kept free of the loop below.
            Key::Raw(bytes) if !self.keyed && bytes.len() == 8 => {
                let hash = fold(self.seeds[0] ^ word_of(bytes), self.seeds[1]);
                fold(hash ^ self.seeds[0], MIX)
            }
            Key::Raw(bytes) if !self.keyed => {
                let mut hash = self.seeds[0];
                for chunk in bytes.chunks(8) {
                    hash = fold(hash ^ word_of(chunk), self.seeds[1]);
                }
                fold(hash ^ self.seeds[0], MIX)
            }
            Key::Raw(bytes) => self.secret.hash_one(bytes),
            Key::Text(text) if !self.keyed => self.text_hash(text),
            Key::Text(text) => self.secret.hash_one(text),
            Key::Composite(key) => self.secret.hash_one(key),
        }
    }

    /// The cheap hash of a text key. Each step multiplies a word of the text
    /// mixed with a secret by another mixed with the state, which begins as the
    /// product of a second secret, with the length, and the first. A product
    /// only forgets a word when one of its factors is zero, and making a factor
    /// zero, or two states agree, takes knowing the secrets.
    #[inline]
    fn text_hash(&self, text: Option<&str>) -> u64 {
        let [seed, multiplier] = self.seeds;
        let Some(text) = text else {
            return fold(seed, MIX);
        };
        let bytes = text.as_bytes();
        let len = bytes.len();
        let word = |at: usize| word_of(&bytes[at..at + 8]);
        let half = |at: usize| {
            u64::from(u32::from_ne_bytes(
                bytes[at..at + 4].try_into().expect("four bytes"),
            ))
        };
        // Multiplied in, so that no word of the text can undo the length.
        let mut state = fold(seed ^ len as u64, multiplier);
        // The two words of the last step read the end of the text, overlapping
        // when it is short. With the length they tell every text apart.
        let (first, second) = if len > 16 {
            let mut at = 0;
            while len - at > 16 {
                state = fold(word(at) ^ multiplier, word(at + 8) ^ state);
                at += 16;
            }
            (word(len - 16), word(len - 8))
        } else if len >= 8 {
            (word(0), word(len - 8))
        } else if len >= 4 {
            (half(0), half(len - 4))
        } else if len > 0 {
            let [low, middle, high] = [bytes[0], bytes[len / 2], bytes[len - 1]].map(u64::from);
            (low << 16 | middle << 8 | high, 0)
        } else {
            (0, 0)
        };
        let hash = fold(first ^ multiplier, second ^ state);
        fold(hash ^ seed, MIX)
    }

    #[inline(always)]
    fn entry(&self, entry: usize) -> &[u64] {
        &self.entries[entry * self.stride..(entry + 1) * self.stride]
    }

    /// Whether `entry` holds `key`, whose hash is `hash` when it is known.
    #[inline(always)]
    fn matches(&self, entry: usize, key: Key<'_>, hash: Option<u64>) -> bool {
        let slot = self.entry(entry);
        let may_be = hash.is_none_or(|hash| slot[0] == hash);
        match key {
            Key::Raw(bytes) if bytes.len() == 8 => slot[0] == word_of(bytes),
            Key::Raw(bytes) => bytes
                .chunks(8)
                .zip(slot)
                .all(|(chunk, word)| word_of(chunk) == *word),
            Key::Text(text) => {
                may_be
                    && match (unsafe { stored_text(slot) }, text) {
                        (Some(stored), Some(text)) => same_bytes(stored, text.as_bytes()),
                        (stored, text) => stored.is_none() && text.is_none(),
                    }
            }
            Key::Composite(key) => {
                may_be && unsafe { &*(slot[1] as usize as *const CompositeKey) } == key
            }
        }
    }

    /// The entry of `key`. Texts have code of their own, which the other kinds
    /// of key do not slow down.
    #[inline(always)]
    fn entry_for(&self, key: Key<'_>) -> Result<usize, u64> {
        match key {
            Key::Text(Some(text)) => self.lookup_text(text),
            key => self.lookup(key),
        }
    }

    #[inline(never)]
    fn lookup_text(&self, text: &str) -> Result<usize, u64> {
        self.lookup(Key::Text(Some(text)))
    }

    /// The entry of `key`, trying the last one found before searching.
    #[inline(always)]
    fn lookup(&self, key: Key<'_>) -> Result<usize, u64> {
        let last = self.last.load(Ordering::Relaxed) as usize;
        if last != 0
            && last <= self.used
            && !matches!(key, Key::Composite(_))
            && self.is_live(last - 1)
            && self.matches(last - 1, key, None)
        {
            return Ok(last - 1);
        }
        let hash = self.hash(key);
        let Some((_, entry)) = self.find(key, hash) else {
            return Err(hash);
        };
        self.last.store(entry as u32 + 1, Ordering::Relaxed);
        Ok(entry)
    }

    /// The index position and entry of `key`.
    #[inline(always)]
    fn find(&self, key: Key<'_>, hash: u64) -> Option<(usize, usize)> {
        if self.index.is_empty() {
            return None;
        }
        let mask = self.index.len() - 1;
        let tag = (hash >> 32) as u32 & !(mask as u32);
        let mut position = hash as usize & mask;
        loop {
            let slot = self.index[position];
            if slot == 0 {
                return None;
            }
            if slot != REMOVED && slot & !(mask as u32) == tag {
                let entry = (slot as usize & mask) - 1;
                if self.matches(entry, key, Some(hash)) {
                    return Some((position, entry));
                }
            }
            position = (position + 1) & mask;
        }
    }

    #[inline]
    fn value_of(&self, entry: usize) -> &[u8] {
        let words = &self.entry(entry)[self.key_words..];
        unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), self.value_size) }
    }

    #[inline]
    fn set_value(&mut self, entry: usize, value: &[u8]) {
        let start = entry * self.stride + self.key_words;
        let words = &mut self.entries[start..(entry + 1) * self.stride];
        assert_eq!(value.len(), self.value_size, "stored value size differs");
        unsafe {
            copy_bytes(value.as_ptr(), words.as_mut_ptr().cast(), value.len());
        }
    }

    #[inline]
    pub(crate) fn get(&self, key: Key<'_>) -> Option<&[u8]> {
        let entry = self.entry_for(key).ok()?;
        Some(self.value_of(entry))
    }

    #[inline]
    pub(crate) fn contains(&self, key: Key<'_>) -> bool {
        self.entry_for(key).is_ok()
    }

    /// Stores `value` under `key` and reports whether the key is new. A failed
    /// reservation leaves the table as it was.
    pub(crate) fn insert(&mut self, key: Key<'_>, value: &[u8]) -> Result<bool, ()> {
        let hash = match self.entry_for(key) {
            Ok(entry) => {
                self.set_value(entry, value);
                return Ok(false);
            }
            Err(hash) => hash,
        };
        self.append(key, value, hash)?;
        Ok(true)
    }

    /// Stores a key that the table does not hold, whose hash is `hash`.
    fn append(&mut self, key: Key<'_>, value: &[u8], hash: u64) -> Result<(), ()> {
        #[cfg(test)]
        if crate::ordered::insert_reservation_fails_for_tests() {
            return Err(());
        }
        if (self.used + 1) * 2 > self.index.len() {
            self.rebuild(false)?;
        }
        self.entries.try_reserve(self.stride).map_err(|_| ())?;
        if !self.removed.is_empty() {
            self.removed.try_reserve(1).map_err(|_| ())?;
        }
        let entry = self.used;
        self.push_key(key, hash)?;
        self.entries.resize((entry + 1) * self.stride, 0);
        if !self.removed.is_empty() {
            self.removed.push(false);
        }
        self.used += 1;
        self.live += 1;
        self.last.store(self.used as u32, Ordering::Relaxed);
        self.set_value(entry, value);
        let probes = self.place(entry, hash);
        self.watch(probes);
        Ok(())
    }

    /// Gives up the cheap hash on meeting a probe sequence chance does not make.
    #[inline]
    fn watch(&mut self, probes: usize) {
        if probes > LONG_PROBE && !self.keyed {
            self.switch_to_keyed_hash();
        }
    }

    #[cold]
    #[inline(never)]
    fn switch_to_keyed_hash(&mut self) {
        self.keyed = true;
        if self.rebuild(true).is_err() {
            // The old index is still in place, and still of use.
            self.keyed = false;
        }
        self.settle();
    }

    fn settle(&mut self) {
        self.fast = self.word && !self.keyed && self.removed.is_empty();
    }

    /// Whether [`Self::find_word`] and [`Self::set_word`] apply.
    #[inline(always)]
    pub(crate) fn fast(&self) -> bool {
        self.fast
    }

    /// The entry of the raw key whose bytes, widened with zeros, are `key`, or
    /// its hash. Only while [`Self::fast`]: nothing is removed, so every entry
    /// the index names is live, and the hash is the cheap one.
    #[inline(always)]
    fn search_word(&self, key: u64) -> Result<usize, u64> {
        debug_assert!(self.fast);
        let last = (self.last.load(Ordering::Relaxed) as usize).wrapping_sub(1);
        if last < self.used && self.word_at(last) == key {
            return Ok(last);
        }
        let hash = fold(
            fold(self.seeds[0] ^ key, self.seeds[1]) ^ self.seeds[0],
            MIX,
        );
        if self.index.is_empty() {
            return Err(hash);
        }
        let mask = self.index.len() - 1;
        let tag = (hash >> 32) as u32 & !(mask as u32);
        let mut position = hash as usize & mask;
        loop {
            // SAFETY: `position` is masked to the length, a power of two.
            let slot = unsafe { *self.index.get_unchecked(position) };
            if slot == 0 {
                return Err(hash);
            }
            if slot & !(mask as u32) == tag {
                let entry = (slot as usize & mask) - 1;
                if self.word_at(entry) == key {
                    self.last.store(entry as u32 + 1, Ordering::Relaxed);
                    return Ok(entry);
                }
            }
            position = (position + 1) & mask;
        }
    }

    /// The key word of `entry`, which is below `used`.
    #[inline(always)]
    fn word_at(&self, entry: usize) -> u64 {
        debug_assert!(entry < self.used);
        // SAFETY: `entries` holds `used` entries of `stride` words.
        unsafe { *self.entries.get_unchecked(entry * self.stride) }
    }

    /// Where the value of the raw key `key` is, until the table next changes.
    #[inline(always)]
    pub(crate) fn find_word(&self, key: u64) -> Option<*const u64> {
        let entry = self.search_word(key).ok()?;
        // SAFETY: the value follows the one key word of a live entry; a table
        // without values only compares this with null.
        Some(unsafe { self.entries.as_ptr().add(entry * self.stride + 1) })
    }

    /// [`Self::insert`] for a word table that is [`Self::fast`]: `value` is the
    /// value's bytes widened with zeros.
    #[inline(always)]
    pub(crate) fn set_word(&mut self, key: u64, value: u64) -> Result<bool, ()> {
        match self.search_word(key) {
            Ok(entry) => {
                if self.stride == 2 {
                    self.entries[entry * 2 + 1] = value;
                }
                Ok(false)
            }
            Err(hash) => self.append_word(key, value, hash).map(|()| true),
        }
    }

    /// Where the value of the text key `text` is, until the table next changes.
    #[inline(always)]
    pub(crate) fn find_text_word(&self, text: &str) -> Option<*const u64> {
        let entry = self.lookup_text(text).ok()?;
        Some(self.value_of(entry).as_ptr().cast())
    }

    /// [`Self::insert`] of a text key with a value of at most eight bytes,
    /// widened with zeros.
    #[inline(always)]
    pub(crate) fn set_text_word(&mut self, text: &str, value: u64) -> Result<bool, ()> {
        assert!(self.value_size <= WORD, "the value takes one word");
        match self.lookup_text(text) {
            Ok(entry) => {
                if self.value_size != 0 {
                    self.entries[entry * self.stride + self.key_words] = value;
                }
                Ok(false)
            }
            Err(hash) => {
                let value = &value.to_le_bytes()[..self.value_size];
                self.append(Key::Text(Some(text)), value, hash)?;
                Ok(true)
            }
        }
    }

    #[inline(never)]
    fn append_word(&mut self, key: u64, value: u64, hash: u64) -> Result<(), ()> {
        let KeyKind::Raw { size } = self.kind else {
            unreachable!("a word table has raw keys")
        };
        let (key, value) = (key.to_le_bytes(), value.to_le_bytes());
        self.append(Key::Raw(&key[..size]), &value[..self.value_size], hash)
    }

    /// Appends the key words of a new entry.
    fn push_key(&mut self, key: Key<'_>, hash: u64) -> Result<(), ()> {
        match key {
            Key::Raw(bytes) => self.entries.extend(bytes.chunks(8).map(word_of)),
            Key::Text(None) => self.entries.extend([hash, NULL_TEXT, 0, 0]),
            Key::Text(Some(text)) if text.len() <= INLINE_TEXT => {
                let mut words = [0_u64; 2];
                unsafe { copy_bytes(text.as_ptr(), words.as_mut_ptr().cast(), text.len()) };
                self.entries
                    .extend([hash, text.len() as u64, words[0], words[1]]);
            }
            Key::Text(Some(text)) => {
                let mut owned = Vec::new();
                owned.try_reserve_exact(text.len()).map_err(|_| ())?;
                owned.extend_from_slice(text.as_bytes());
                let pointer = Box::into_raw(owned.into_boxed_slice()).cast::<u8>();
                self.entries
                    .extend([hash, text.len() as u64, pointer as usize as u64, 0]);
            }
            Key::Composite(key) => {
                let pointer = Box::into_raw(Box::new(key.try_clone()?));
                self.entries.extend([hash, pointer as usize as u64]);
            }
        }
        Ok(())
    }

    /// Releases what the key words of an entry own.
    fn drop_key(&mut self, entry: usize) {
        let slot = self.entry(entry);
        match self.kind {
            KeyKind::Raw { .. } => {}
            KeyKind::Text => {
                if slot[1] != NULL_TEXT && slot[1] as usize > INLINE_TEXT {
                    let text = std::ptr::slice_from_raw_parts_mut(
                        slot[2] as usize as *mut u8,
                        slot[1] as usize,
                    );
                    drop(unsafe { Box::from_raw(text) });
                }
            }
            KeyKind::Composite => {
                drop(unsafe { Box::from_raw(slot[1] as usize as *mut CompositeKey) });
            }
        }
    }

    /// Enters `entry` in the index and returns how far it had to look.
    fn place(&mut self, entry: usize, hash: u64) -> usize {
        let mask = self.index.len() - 1;
        let mut position = hash as usize & mask;
        let mut probes = 0;
        while self.index[position] != 0 && self.index[position] != REMOVED {
            position = (position + 1) & mask;
            probes += 1;
        }
        self.index[position] = (hash >> 32) as u32 & !(mask as u32) | (entry as u32 + 1);
        probes
    }

    /// Makes an index with room to grow and closes the gaps removals left.
    ///
    /// `rehash` says that the hash of the table has changed, so that the one a
    /// text entry holds is no longer its key's.
    fn rebuild(&mut self, rehash: bool) -> Result<(), ()> {
        let slots = ((self.live + 1) * 3).next_power_of_two().max(8);
        if slots > 1 << 31 {
            return Err(());
        }
        let mut index = Vec::new();
        index.try_reserve_exact(slots).map_err(|_| ())?;
        index.resize(slots, 0);
        if !self.removed.is_empty() {
            let mut kept = 0;
            for entry in 0..self.used {
                if !self.removed[entry] {
                    let start = entry * self.stride;
                    self.entries
                        .copy_within(start..start + self.stride, kept * self.stride);
                    kept += 1;
                }
            }
            self.entries.truncate(kept * self.stride);
            self.removed.clear();
            self.used = kept;
        }
        self.settle();
        self.index = index;
        for entry in 0..self.used {
            let hash = match self.kind {
                KeyKind::Raw { size } => {
                    let words = self.entry(entry).as_ptr().cast::<u8>();
                    self.hash(Key::Raw(unsafe { std::slice::from_raw_parts(words, size) }))
                }
                KeyKind::Text if rehash => {
                    let hash = self.hash(self.key_of(entry));
                    self.entries[entry * self.stride] = hash;
                    hash
                }
                KeyKind::Text | KeyKind::Composite => self.entry(entry)[0],
            };
            self.place(entry, hash);
        }
        Ok(())
    }

    pub(crate) fn remove(&mut self, key: Key<'_>) -> bool {
        let Some((position, entry)) = self.find(key, self.hash(key)) else {
            return false;
        };
        self.index[position] = REMOVED;
        self.drop_key(entry);
        if self.removed.is_empty() {
            self.removed.resize(self.used, false);
        }
        self.removed[entry] = true;
        self.live -= 1;
        self.fast = false;
        true
    }

    #[inline]
    fn is_live(&self, entry: usize) -> bool {
        self.removed.is_empty() || !self.removed[entry]
    }

    pub(crate) fn clear(&mut self) {
        for entry in 0..self.used {
            if self.is_live(entry) {
                self.drop_key(entry);
            }
        }
        self.index.clear();
        self.entries.clear();
        self.removed.clear();
        self.used = 0;
        self.live = 0;
        self.settle();
    }

    /// Keys and values in insertion order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (Key<'_>, &[u8])> {
        (0..self.used)
            .filter(|&entry| self.is_live(entry))
            .map(|entry| (self.key_of(entry), self.value_of(entry)))
    }

    fn key_of(&self, entry: usize) -> Key<'_> {
        let slot = self.entry(entry);
        match self.kind {
            KeyKind::Raw { size } => {
                Key::Raw(unsafe { std::slice::from_raw_parts(slot.as_ptr().cast(), size) })
            }
            KeyKind::Text => Key::Text(
                unsafe { stored_text(slot) }
                    .map(|bytes| unsafe { std::str::from_utf8_unchecked(bytes) }),
            ),
            KeyKind::Composite => {
                Key::Composite(unsafe { &*(slot[1] as usize as *const CompositeKey) })
            }
        }
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        self.clear();
    }
}

/// # Safety
/// `slot` must be the words of a live text entry.
#[inline(always)]
unsafe fn stored_text(slot: &[u64]) -> Option<&[u8]> {
    if slot[1] == NULL_TEXT {
        return None;
    }
    let len = slot[1] as usize;
    let bytes = if len <= INLINE_TEXT {
        slot[2..].as_ptr().cast::<u8>()
    } else {
        slot[2] as usize as *const u8
    };
    Some(unsafe { std::slice::from_raw_parts(bytes, len) })
}

#[inline]
fn word_of(bytes: &[u8]) -> u64 {
    match bytes.try_into() {
        Ok(word) => u64::from_ne_bytes(word),
        Err(_) => {
            let mut word = [0_u8; 8];
            word[..bytes.len()].copy_from_slice(bytes);
            u64::from_ne_bytes(word)
        }
    }
}

#[inline]
fn fold(left: u64, right: u64) -> u64 {
    let product = u128::from(left) * u128::from(right);
    product as u64 ^ (product >> 64) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(value: u64) -> [u8; 8] {
        value.to_ne_bytes()
    }

    fn keys(table: &Table) -> Vec<u64> {
        table
            .iter()
            .map(|(key, _)| match key {
                Key::Raw(bytes) => u64::from_ne_bytes(bytes.try_into().unwrap()),
                _ => panic!("a raw table"),
            })
            .collect()
    }

    /// A long run of insertions, updates and removals agrees with a model that
    /// keeps insertion order.
    #[test]
    fn removal_and_growth_keep_insertion_order() {
        let mut table = Table::new(KeyKind::Raw { size: 8 }, 8);
        let mut model: Vec<(u64, u64)> = Vec::new();
        let mut seed = 42_u64;
        for step in 0..20_000_u64 {
            seed = seed.wrapping_mul(16_807) % 2_147_483_647;
            let key = seed % 700;
            let found = model.iter().position(|(stored, _)| *stored == key);
            if seed % 5 < 2 {
                assert_eq!(table.remove(Key::Raw(&word(key))), found.is_some());
                if let Some(found) = found {
                    model.remove(found);
                }
            } else {
                let new = table.insert(Key::Raw(&word(key)), &word(step));
                assert_eq!(new, Ok(found.is_none()));
                match found {
                    Some(found) => model[found].1 = step,
                    None => model.push((key, step)),
                }
            }
            assert_eq!(table.len(), model.len());
        }
        assert_eq!(
            keys(&table),
            model.iter().map(|(key, _)| *key).collect::<Vec<_>>()
        );
        for (key, value) in &model {
            assert_eq!(table.get(Key::Raw(&word(*key))), Some(&word(*value)[..]));
        }
    }

    #[test]
    fn text_keys_of_every_length_and_null_are_distinct() {
        let mut table = Table::new(KeyKind::Text, 8);
        let texts: Vec<String> = (0..40).map(|length| "é".repeat(length)).collect();
        assert_eq!(table.insert(Key::Text(None), &word(99)), Ok(true));
        for (number, text) in texts.iter().enumerate() {
            assert_eq!(
                table.insert(Key::Text(Some(text)), &word(number as u64)),
                Ok(true)
            );
        }
        assert!(table.remove(Key::Text(Some(&texts[30]))));
        assert!(!table.contains(Key::Text(Some(&texts[30]))));
        assert_eq!(table.get(Key::Text(None)), Some(&word(99)[..]));
        for (number, text) in texts.iter().enumerate().filter(|(number, _)| *number != 30) {
            assert_eq!(
                table.get(Key::Text(Some(text))),
                Some(&word(number as u64)[..])
            );
        }
        table.clear();
        assert!(table.is_empty() && !table.contains(Key::Text(None)));
    }

    /// The farthest any entry of `table` sits from where its hash sends it.
    fn longest_displacement(table: &Table) -> usize {
        let mask = table.index.len() - 1;
        table
            .index
            .iter()
            .enumerate()
            .filter(|&(_, &slot)| slot != 0 && slot != REMOVED)
            .map(|(position, &slot)| {
                let entry = (slot as usize & mask) - 1;
                let home = table.hash(table.key_of(entry)) as usize & mask;
                position.wrapping_sub(home) & mask
            })
            .max()
            .unwrap_or(0)
    }

    /// Text keys that all land in one place move the table to the keyed hash,
    /// which rehashes what it holds and spreads them.
    #[test]
    fn colliding_text_keys_move_the_table_to_the_keyed_hash() {
        let mut table = Table::new(KeyKind::Text, 8);
        assert!(!table.keyed);
        let colliding: Vec<String> = (0..)
            .map(|number| format!("key number {number}"))
            .filter(|text| table.hash(Key::Text(Some(text))) & 0x3FF == 0)
            .take(200)
            .collect();
        assert_eq!(table.insert(Key::Text(None), &word(7)), Ok(true));
        for (number, text) in colliding.iter().enumerate() {
            let key = Key::Text(Some(text));
            assert_eq!(table.insert(key, &word(number as u64)), Ok(true));
        }
        assert!(table.keyed);
        assert!(longest_displacement(&table) < LONG_PROBE);
        assert_eq!(table.get(Key::Text(None)), Some(&word(7)[..]));
        for (number, text) in colliding.iter().enumerate() {
            let key = Key::Text(Some(text));
            assert_eq!(table.get(key), Some(&word(number as u64)[..]));
            assert_eq!(table.insert(key, &word(1)), Ok(false));
        }
        assert_eq!(table.len(), 201);
    }

    /// Texts that differ only in length, or in bytes the length of a step
    /// could drop, hash apart.
    #[test]
    fn the_text_hash_reads_every_byte_and_the_length() {
        let table = Table::new(KeyKind::Text, 0);
        let mut texts = Vec::new();
        for length in 0..70 {
            let base = "\0".repeat(length);
            for at in 0..length {
                let mut changed = base.clone().into_bytes();
                changed[at] = 1;
                texts.push(String::from_utf8(changed).unwrap());
            }
            texts.push(base);
        }
        let mut hashes: Vec<u64> = texts
            .iter()
            .map(|text| table.hash(Key::Text(Some(text))))
            .collect();
        hashes.sort_unstable();
        hashes.dedup();
        assert_eq!(hashes.len(), texts.len());
    }

    /// Keys that all land in one place make the table give up its cheap hash.
    #[test]
    fn a_long_probe_sequence_moves_the_table_to_the_keyed_hash() {
        let mut table = Table::new(KeyKind::Raw { size: 8 }, 0);
        let colliding: Vec<u64> = (0..)
            .filter(|&key| table.hash(Key::Raw(&word(key))) & 0x3FF == 0)
            .take(200)
            .collect();
        for &key in &colliding {
            assert_eq!(table.insert(Key::Raw(&word(key)), &[]), Ok(true));
        }
        assert!(table.keyed);
        assert!(!table.fast(), "the word paths use the cheap hash only");
        assert_eq!(keys(&table), colliding);
        assert!(
            colliding
                .iter()
                .all(|&key| table.contains(Key::Raw(&word(key))))
        );
    }

    #[test]
    fn word_paths_agree_with_the_general_ones_for_every_key_width() {
        for size in [1_usize, 2, 4, 8] {
            let mut table = Table::new(KeyKind::Raw { size }, size);
            // Distinct keys of this width, high bit set in some.
            let limit = if size == 1 { 256 } else { 3000 };
            let key = |number: u64| number.wrapping_mul(0x0101_0101_0101_0101) >> (64 - size * 8);
            let number = |number: u64| if size == 1 { key(number) } else { number * 21 };
            assert!(table.fast());
            assert!(table.find_word(1).is_none());
            for index in 0..limit {
                let (key, value) = (number(index), index & 0x7F);
                if index % 2 == 0 {
                    assert_eq!(table.set_word(key, value), Ok(true));
                } else {
                    let (key, value) = (key.to_le_bytes(), value.to_le_bytes());
                    assert_eq!(
                        table.insert(Key::Raw(&key[..size]), &value[..size]),
                        Ok(true)
                    );
                }
            }
            for index in 0..limit {
                let key = number(index);
                let bytes = key.to_le_bytes();
                let value = table.get(Key::Raw(&bytes[..size])).unwrap();
                assert_eq!(value[0], (index & 0x7F) as u8);
                // SAFETY: the table has not changed since the search.
                assert_eq!(unsafe { *table.find_word(key).unwrap() }, index & 0x7F);
                assert_eq!(table.set_word(key, 5), Ok(false));
                assert_eq!(table.get(Key::Raw(&bytes[..size])).unwrap()[0], 5);
            }
            assert_eq!(table.iter().count() as u64, limit);
        }
    }

    #[test]
    fn a_removal_turns_the_word_paths_off_until_the_table_is_rebuilt() {
        let mut table = Table::new(KeyKind::Raw { size: 4 }, 0);
        for key in 0..10 {
            table.set_word(key, 0).unwrap();
        }
        assert!(table.remove(Key::Raw(&3_u32.to_le_bytes())));
        assert!(!table.fast());
        for key in 10..100_u32 {
            table.insert(Key::Raw(&key.to_le_bytes()), &[]).unwrap();
        }
        assert!(table.fast(), "growth closed the gap");
        assert!(table.find_word(3).is_none());
        assert!(table.find_word(99).is_some());
        table.remove(Key::Raw(&4_u32.to_le_bytes()));
        table.clear();
        assert!(table.fast() && table.find_word(5).is_none());
    }

    #[test]
    fn only_raw_keys_with_small_values_have_word_paths() {
        assert!(!Table::new(KeyKind::Text, 8).fast());
        assert!(!Table::new(KeyKind::Composite, 0).fast());
        assert!(!Table::new(KeyKind::Raw { size: 16 }, 0).fast());
        assert!(!Table::new(KeyKind::Raw { size: 8 }, 16).fast());
    }
}
