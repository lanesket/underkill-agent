use super::{http, model::Api, session};
use anyhow::{Context, Result};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    num::NonZeroU64,
    path::PathBuf,
    time::Instant,
};

type Limits = BTreeMap<String, u64>;

pub struct Catalog<'a> {
    api: &'a Api<'a>,
    path: PathBuf,
    manual: Option<(String, u64)>,
    limits: RefCell<Limits>,
    fetched: Cell<Option<(bool, Instant)>>,
}

fn valid(id: &str, n: u64) -> bool {
    n > 0 && !id.is_empty() && id.bytes().all(|b| b.is_ascii_graphic())
}

impl<'a> Catalog<'a> {
    pub fn new(api: &'a Api, initial: &str) -> Result<Self> {
        let mut key = DefaultHasher::new();
        http::base().hash(&mut key);
        let path = session::root()?.join(format!(".models-{:x}", key.finish()));
        let cached = || {
            let age = path.metadata().ok()?.modified().ok()?.elapsed().ok()?;
            if age.as_secs() >= 86400 {
                return None;
            }
            serde_json::from_slice::<Limits>(&fs::read(&path).ok()?).ok()
        };
        let mut limits = cached().unwrap_or_default();
        limits.retain(|id, n| valid(id, *n));
        let manual = super::setting("UNDERKILL_WINDOW")
            .map(|n| n.parse::<NonZeroU64>())
            .transpose()
            .context("UNDERKILL_WINDOW must be a positive token count")?
            .map(|n| (initial.to_owned(), n.get()));
        Ok(Self {
            api,
            path,
            manual,
            limits: RefCell::new(limits),
            fetched: Cell::new(None),
        })
    }

    fn load(&self) -> Option<Limits> {
        let r = (self.api)(None).ok()?;
        if r.code != 200 {
            return None;
        }
        let entries = r.data["data"].as_array()?;
        let limits: Limits = entries
            .iter()
            .filter_map(|m| {
                let id = m["id"].as_str()?;
                let n = m["context_length"].as_u64()?;
                valid(id, n).then(|| (id.to_owned(), n))
            })
            .collect();
        if limits.is_empty() {
            return None;
        }
        let tmp = self
            .path
            .with_extension(format!("tmp-{}", std::process::id()));
        if fs::write(&tmp, serde_json::to_vec(&limits).ok()?).is_ok() {
            let _ = fs::rename(tmp, &self.path);
        }
        Some(limits)
    }

    pub fn known(&self, id: &str) -> Option<u64> {
        if let Some((name, n)) = &self.manual
            && id == name
        {
            return Some(*n);
        }
        self.limits.borrow().get(id).copied()
    }

    fn refresh(&self, explicit: bool) {
        if self
            .fetched
            .get()
            .is_some_and(|(ok, at)| ok || !explicit && at.elapsed().as_secs() < 30)
        {
            return;
        }
        let models = self.load();
        self.fetched.set(Some((models.is_some(), Instant::now())));
        if let Some(models) = models {
            self.limits.replace(models);
        }
    }

    pub fn window(&self, id: &str, explicit: bool) -> Option<u64> {
        self.known(id).or_else(|| {
            self.refresh(explicit);
            self.known(id)
        })
    }

    pub fn matches(&self, prefix: &str) -> Vec<String> {
        if self.limits.borrow().is_empty() {
            self.refresh(true);
        }
        let mut ids: Vec<_> = self
            .limits
            .borrow()
            .keys()
            .filter(|id| id.starts_with(prefix))
            .cloned()
            .collect();
        if let Some((id, _)) = &self.manual
            && id.starts_with(prefix)
            && let Err(i) = ids.binary_search(id)
        {
            ids.insert(i, id.clone());
        }
        ids
    }
}
