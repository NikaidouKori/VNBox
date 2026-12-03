use std::collections::HashSet;

/// 候选密码条目（可来自用户显式指定或密码本）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordCandidate {
    /// 若来自数据库密码本则携带其 ID，用于成功后更新 `last_used_at`。
    pub id: Option<String>,
    pub password: String,
}

impl PasswordCandidate {
    pub fn explicit(password: impl Into<String>) -> Self {
        Self {
            id: None,
            password: password.into(),
        }
    }

    pub fn from_book(id: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            id: Some(id.into()),
            password: password.into(),
        }
    }
}

/// 组装去重后的密码尝试序列：显式指定密码 -> 外层已成功密码 -> 密码本候选密码。
pub(super) fn build_password_candidates(
    explicit: &[String],
    remembered: &[PasswordCandidate],
    extra: &[PasswordCandidate],
) -> Vec<PasswordCandidate> {
    let mut seen = HashSet::new();
    explicit
        .iter()
        .map(PasswordCandidate::explicit)
        .chain(remembered.iter().cloned())
        .chain(extra.iter().cloned())
        .filter(|c| !c.password.is_empty() && seen.insert(c.password.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_are_ordered_and_deduplicated() {
        let result = build_password_candidates(
            &["a".into(), "".into(), "b".into()],
            &[
                PasswordCandidate::explicit("b"),
                PasswordCandidate::explicit("c"),
            ],
            &[
                PasswordCandidate::from_book("id-a", "a"),
                PasswordCandidate::from_book("id-d", "d"),
            ],
        );
        let passwords: Vec<&str> = result.iter().map(|c| c.password.as_str()).collect();
        assert_eq!(passwords, ["a", "b", "c", "d"]);
        assert_eq!(result[3].id.as_deref(), Some("id-d"));
    }
}
