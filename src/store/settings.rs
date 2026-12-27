use super::{
    ContextModeStore, DEFAULT_ACTIVE_CATEGORIES, DEFAULT_CUTOFF_BYTES,
    DEFAULT_MAX_AUTO_INDEX_BYTES, FILE_CATEGORIES, default_exempt_extensions, find_file_category,
    format_exempt_summary,
};
use rusqlite::{OptionalExtension, params};
use std::collections::HashSet;

impl ContextModeStore {
    pub fn get_meta(&mut self, key: &str) -> Option<String> {
        if self.open().is_err() {
            return None;
        }
        self.conn
            .as_ref()
            .unwrap()
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_meta(&mut self, key: &str, value: &str) {
        if self.open().is_ok() {
            let _ = self.conn.as_ref().unwrap().execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            );
        }
    }

    pub fn delete_meta(&mut self, key: &str) {
        if self.open().is_ok() {
            let _ = self
                .conn
                .as_ref()
                .unwrap()
                .execute("DELETE FROM meta WHERE key = ?1", params![key]);
        }
    }

    pub fn clear_session_overrides(&mut self) {
        if self.open().is_ok() {
            let _ = self.conn.as_ref().unwrap().execute(
                "DELETE FROM meta WHERE key LIKE '%:session:app' OR key LIKE '%:session:default'",
                [],
            );
        }
    }

    pub fn has_cutoff_override(&mut self, session_id: Option<&str>) -> bool {
        let Some(sid) = session_id else {
            return false;
        };
        if sid.is_empty() || sid == "all" || sid == "lifetime" {
            return false;
        }
        self.get_meta(&format!("cutoff:session:{sid}")).is_some()
    }

    pub fn get_cutoff(&mut self, session_id: Option<&str>) -> u64 {
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
            && sid != "lifetime"
        {
            if let Some(val) = self.get_meta(&format!("cutoff:session:{sid}"))
                && let Ok(parsed) = val.parse::<u64>()
            {
                return parsed;
            }
            if sid != "app"
                && let Some(app_val) = self.get_meta("cutoff:session:app")
                && let Ok(parsed) = app_val.parse::<u64>()
            {
                return parsed;
            }
        }

        if let Ok(env_val) = std::env::var("CONTEXT_MODE_MAX_READ_BYTES")
            && let Ok(parsed) = env_val.trim().parse::<u64>()
        {
            return parsed;
        }

        if let Some(global_val) = self.get_meta("cutoff:global")
            && let Ok(parsed) = global_val.parse::<u64>()
        {
            return parsed;
        }

        DEFAULT_CUTOFF_BYTES
    }

    pub fn set_cutoff(&mut self, bytes: u64, session_id: Option<&str>) -> u64 {
        let num_str = bytes.to_string();
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
            && sid != "lifetime"
        {
            self.set_meta(&format!("cutoff:session:{sid}"), &num_str);
        } else {
            self.set_meta("cutoff:global", &num_str);
            self.delete_meta("cutoff:session:app");
            self.delete_meta("cutoff:session:default");
        }
        bytes
    }

    pub fn get_max_auto_index_bytes(&mut self, session_id: Option<&str>) -> u64 {
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
            && sid != "lifetime"
        {
            if let Some(val) = self.get_meta(&format!("max_auto_index:session:{sid}"))
                && let Ok(parsed) = val.parse::<u64>()
            {
                return parsed;
            }
            if sid != "app"
                && let Some(app_val) = self.get_meta("max_auto_index:session:app")
                && let Ok(parsed) = app_val.parse::<u64>()
            {
                return parsed;
            }
        }

        if let Ok(env_val) = std::env::var("CONTEXT_MODE_MAX_AUTO_INDEX_BYTES")
            && let Ok(parsed) = env_val.trim().parse::<u64>()
        {
            return parsed;
        }

        if let Some(global_val) = self.get_meta("max_auto_index:global")
            && let Ok(parsed) = global_val.parse::<u64>()
        {
            return parsed;
        }

        DEFAULT_MAX_AUTO_INDEX_BYTES
    }

    pub fn set_max_auto_index_bytes(&mut self, bytes: u64, session_id: Option<&str>) -> u64 {
        let num_str = bytes.to_string();
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
            && sid != "lifetime"
        {
            self.set_meta(&format!("max_auto_index:session:{sid}"), &num_str);
        } else {
            self.set_meta("max_auto_index:global", &num_str);
            self.delete_meta("max_auto_index:session:app");
            self.delete_meta("max_auto_index:session:default");
        }
        bytes
    }

    fn recompute_exempt_extensions(&mut self, session_id: Option<&str>) -> Vec<String> {
        let active_cats = self.get_exempt_categories(session_id);
        let customs = self.get_custom_exempt_extensions(session_id);
        let mut seen = HashSet::new();
        let mut combined = Vec::new();
        for ext in customs {
            if seen.insert(ext.clone()) {
                combined.push(ext);
            }
        }
        for cat_id in active_cats {
            if let Some(cat) = find_file_category(&cat_id) {
                for &ext in cat.extensions {
                    if seen.insert(ext.to_string()) {
                        combined.push(ext.to_string());
                    }
                }
            }
        }
        let serialized = serde_json::to_string(&combined).unwrap_or_else(|_| "[]".to_string());
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
        {
            self.set_meta(&format!("exempt_ext:session:{sid}"), &serialized);
        } else {
            self.set_meta("exempt_ext:global", &serialized);
        }
        combined
    }

    pub fn get_exempt_categories(&mut self, session_id: Option<&str>) -> Vec<String> {
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
        {
            if let Some(raw) = self.get_meta(&format!("exempt_categories:session:{sid}"))
                && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&raw)
            {
                return parsed;
            }
            if sid != "app"
                && let Some(app_raw) = self.get_meta("exempt_categories:session:app")
                && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&app_raw)
            {
                return parsed;
            }
        }
        if let Some(global_raw) = self.get_meta("exempt_categories:global")
            && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&global_raw)
        {
            return parsed;
        }
        DEFAULT_ACTIVE_CATEGORIES
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    }

    pub fn set_exempt_categories(
        &mut self,
        categories: Option<&[String]>,
        session_id: Option<&str>,
    ) -> Vec<String> {
        let mut seen = HashSet::new();
        let clean_list: Vec<String> = match categories {
            Some(cats) => cats
                .iter()
                .map(|c| c.trim().to_ascii_lowercase())
                .filter(|c| find_file_category(c).is_some())
                .filter(|c| seen.insert(c.clone()))
                .collect(),
            None => DEFAULT_ACTIVE_CATEGORIES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        };
        let serialized = serde_json::to_string(&clean_list).unwrap_or_else(|_| "[]".to_string());
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
        {
            self.set_meta(&format!("exempt_categories:session:{sid}"), &serialized);
        } else {
            self.set_meta("exempt_categories:global", &serialized);
        }
        self.recompute_exempt_extensions(session_id);
        clean_list
    }

    pub fn toggle_exempt_category(
        &mut self,
        category_id: &str,
        enabled: Option<bool>,
        session_id: Option<&str>,
    ) -> Vec<String> {
        let mut active = self.get_exempt_categories(session_id);
        let cat = category_id.trim().to_ascii_lowercase();
        if find_file_category(&cat).is_none() {
            return active;
        }
        let is_currently_active = active.iter().any(|c| c == &cat);
        let should_enable = enabled.unwrap_or(!is_currently_active);

        if should_enable && !is_currently_active {
            active.push(cat);
        } else if !should_enable && is_currently_active {
            active.retain(|c| c != &cat);
        } else {
            return active;
        }
        self.set_exempt_categories(Some(&active), session_id)
    }

    pub fn get_custom_exempt_extensions(&mut self, session_id: Option<&str>) -> Vec<String> {
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
        {
            if let Some(raw) = self.get_meta(&format!("custom_exempt_ext:session:{sid}"))
                && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&raw)
            {
                return parsed;
            }
            if sid != "app"
                && let Some(app_raw) = self.get_meta("custom_exempt_ext:session:app")
                && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&app_raw)
            {
                return parsed;
            }
        }
        if let Some(global_raw) = self.get_meta("custom_exempt_ext:global")
            && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&global_raw)
        {
            return parsed;
        }
        Vec::new()
    }

    pub fn set_custom_exempt_extensions(
        &mut self,
        extensions: &[String],
        session_id: Option<&str>,
    ) -> Vec<String> {
        let mut seen = HashSet::new();
        let clean_list: Vec<String> = extensions
            .iter()
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .map(|e| {
                if e.starts_with('.') {
                    e
                } else {
                    format!(".{e}")
                }
            })
            .filter(|e| seen.insert(e.clone()))
            .collect();
        let serialized = serde_json::to_string(&clean_list).unwrap_or_else(|_| "[]".to_string());
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
        {
            self.set_meta(&format!("custom_exempt_ext:session:{sid}"), &serialized);
        } else {
            self.set_meta("custom_exempt_ext:global", &serialized);
        }
        self.recompute_exempt_extensions(session_id);
        clean_list
    }

    pub fn add_custom_exempt_extension(
        &mut self,
        ext: &str,
        session_id: Option<&str>,
    ) -> Vec<String> {
        let mut list = self.get_custom_exempt_extensions(session_id);
        let clean = ext.trim().to_ascii_lowercase();
        if clean.is_empty() {
            return list;
        }
        let formatted = if clean.starts_with('.') {
            clean
        } else {
            format!(".{clean}")
        };
        if !list.iter().any(|e| e == &formatted) {
            list.push(formatted);
            self.set_custom_exempt_extensions(&list, session_id);
        }
        list
    }

    pub fn remove_custom_exempt_extension(
        &mut self,
        ext: &str,
        session_id: Option<&str>,
    ) -> Vec<String> {
        let list = self.get_custom_exempt_extensions(session_id);
        let clean = ext.trim().to_ascii_lowercase();
        let formatted = if clean.starts_with('.') {
            clean
        } else {
            format!(".{clean}")
        };
        let filtered: Vec<String> = list.into_iter().filter(|e| e != &formatted).collect();
        self.set_custom_exempt_extensions(&filtered, session_id);
        filtered
    }

    pub fn get_exempt_extensions(&mut self, session_id: Option<&str>) -> Vec<String> {
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
        {
            if let Some(raw) = self.get_meta(&format!("exempt_ext:session:{sid}"))
                && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&raw)
            {
                return parsed;
            }
            if sid != "app"
                && let Some(app_raw) = self.get_meta("exempt_ext:session:app")
                && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&app_raw)
            {
                return parsed;
            }
        }
        if let Some(global_raw) = self.get_meta("exempt_ext:global")
            && let Ok(parsed) = serde_json::from_str::<Vec<String>>(&global_raw)
        {
            return parsed;
        }
        default_exempt_extensions()
    }

    pub fn get_exempt_summary(&mut self, session_id: Option<&str>) -> String {
        let active_cats = self.get_exempt_categories(session_id);
        let customs = self.get_custom_exempt_extensions(session_id);
        format_exempt_summary(&active_cats, &customs)
    }

    pub fn set_exempt_extensions(
        &mut self,
        extensions: Option<&[String]>,
        session_id: Option<&str>,
    ) -> Vec<String> {
        let Some(exts) = extensions else {
            self.set_exempt_categories(None, session_id);
            self.set_custom_exempt_extensions(&[], session_id);
            return self.get_exempt_extensions(session_id);
        };
        let mut seen = HashSet::new();
        let clean_list: Vec<String> = exts
            .iter()
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .map(|e| {
                if e.starts_with('.') {
                    e
                } else {
                    format!(".{e}")
                }
            })
            .filter(|e| seen.insert(e.clone()))
            .collect();

        let mut active_cats = Vec::new();
        let mut cat_exts = HashSet::new();
        for cat in FILE_CATEGORIES {
            if cat
                .extensions
                .iter()
                .any(|e| clean_list.iter().any(|c| c == e))
            {
                active_cats.push(cat.id.to_string());
                for &e in cat.extensions {
                    cat_exts.insert(e);
                }
            }
        }
        let customs: Vec<String> = clean_list
            .into_iter()
            .filter(|e| !cat_exts.contains(e.as_str()))
            .collect();

        self.set_exempt_categories(Some(&active_cats), session_id);
        self.set_custom_exempt_extensions(&customs, session_id);
        self.get_exempt_extensions(session_id)
    }

    pub fn add_exempt_extension(&mut self, ext: &str, session_id: Option<&str>) -> Vec<String> {
        self.add_custom_exempt_extension(ext, session_id);
        self.get_exempt_extensions(session_id)
    }

    pub fn remove_exempt_extension(&mut self, ext: &str, session_id: Option<&str>) -> Vec<String> {
        self.remove_custom_exempt_extension(ext, session_id);
        self.get_exempt_extensions(session_id)
    }

    pub fn is_paused(&mut self, session_id: Option<&str>) -> bool {
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
        {
            if let Some(val) = self.get_meta(&format!("paused:session:{sid}")) {
                return val == "true" || val == "1";
            }
            if sid != "app"
                && let Some(app_val) = self.get_meta("paused:session:app")
            {
                return app_val == "true" || app_val == "1";
            }
        }
        if let Some(global_val) = self.get_meta("paused:global") {
            return global_val == "true" || global_val == "1";
        }
        false
    }

    pub fn set_paused(&mut self, paused: bool, session_id: Option<&str>) -> bool {
        let str_val = if paused { "true" } else { "false" };
        if let Some(sid) = session_id
            && !sid.is_empty()
            && sid != "all"
        {
            self.set_meta(&format!("paused:session:{sid}"), str_val);
        } else {
            self.set_meta("paused:global", str_val);
        }
        paused
    }

    pub fn get_auto_rtk_overwrite(&mut self) -> bool {
        matches!(
            self.get_meta("ergonomics:auto_rtk_overwrite").as_deref(),
            Some("true" | "1")
        )
    }

    pub fn set_auto_rtk_overwrite(&mut self, enabled: bool) -> bool {
        let str_val = if enabled { "true" } else { "false" };
        self.set_meta("ergonomics:auto_rtk_overwrite", str_val);
        enabled
    }

    pub fn get_protect_mirrors_git(&mut self) -> bool {
        !matches!(
            self.get_meta("ergonomics:protect_mirrors_git").as_deref(),
            Some("false" | "0")
        )
    }

    pub fn set_protect_mirrors_git(&mut self, enabled: bool) -> bool {
        let str_val = if enabled { "true" } else { "false" };
        self.set_meta("ergonomics:protect_mirrors_git", str_val);
        enabled
    }

    pub fn get_scrub_sandbox_env(&mut self) -> bool {
        matches!(
            self.get_meta("ergonomics:scrub_sandbox_env").as_deref(),
            Some("true" | "1")
        )
    }

    pub fn set_scrub_sandbox_env(&mut self, enabled: bool) -> bool {
        let str_val = if enabled { "true" } else { "false" };
        self.set_meta("ergonomics:scrub_sandbox_env", str_val);
        enabled
    }

    pub fn get_auto_tee_filter(&mut self) -> bool {
        matches!(
            self.get_meta("ergonomics:auto_tee_filter").as_deref(),
            Some("true" | "1")
        )
    }

    pub fn set_auto_tee_filter(&mut self, enabled: bool) -> bool {
        let str_val = if enabled { "true" } else { "false" };
        self.set_meta("ergonomics:auto_tee_filter", str_val);
        enabled
    }
}
