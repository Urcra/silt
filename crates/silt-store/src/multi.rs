//! Multi-repo projects this machine knows, and their members (ADR 0225).

use std::path::PathBuf;

use silt_types::MemberPath;

use crate::{Store, StoreError};

/// A multi-repo project as this machine keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiProjectRecord {
    /// Its key, `silt:multi/<id>`.
    pub project: String,
    pub name: String,
    /// Its own folder on this machine, where its threads' agents start;
    /// none until it's made or cloned here.
    pub folder: Option<PathBuf>,
    pub members: Vec<MemberRecord>,
}

/// A member as kept: `kind` is `repository`, `folder` or `subfolder`,
/// and `source` a repository project's key or a folder's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberRecord {
    pub path: MemberPath,
    pub kind: String,
    pub source: String,
    pub subfolder: Option<String>,
    pub fixed: bool,
}

impl Store {
    /// Every multi-repo project this machine knows, by key.
    pub async fn multi_projects(&self) -> Result<Vec<MultiProjectRecord>, StoreError> {
        let projects =
            sqlx::query!("SELECT project, name, folder FROM multi_projects ORDER BY project").fetch_all(&self.pool).await?;
        let members = sqlx::query!(
            r#"SELECT project, path, kind, source, subfolder, fixed AS "fixed: bool"
            FROM multi_members ORDER BY project, position"#
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(projects
            .into_iter()
            .map(|project| {
                let members = members
                    .iter()
                    .filter(|member| member.project == project.project)
                    .filter_map(|member| {
                        Some(MemberRecord {
                            path: MemberPath::new(member.path.clone()).ok()?,
                            kind: member.kind.clone(),
                            source: member.source.clone(),
                            subfolder: member.subfolder.clone(),
                            fixed: member.fixed,
                        })
                    })
                    .collect();
                MultiProjectRecord {
                    project: project.project,
                    name: project.name,
                    folder: project.folder.map(PathBuf::from),
                    members,
                }
            })
            .collect())
    }

    /// The multi-repo project `project`, if this machine knows it.
    pub async fn multi_project(&self, project: &str) -> Result<Option<MultiProjectRecord>, StoreError> {
        Ok(self.multi_projects().await?.into_iter().find(|record| record.project == project))
    }

    /// Keeps `record` as this machine's copy of the project, its members
    /// replaced. A folder of none keeps the one already kept.
    pub async fn set_multi_project(&self, record: &MultiProjectRecord) -> Result<(), StoreError> {
        let _wrote = self.writing_records();
        let folder = record.folder.as_ref().map(|folder| folder.to_string_lossy().into_owned());
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            "INSERT INTO multi_projects (project, name, folder) VALUES (?, ?, ?)
             ON CONFLICT (project) DO UPDATE SET name = excluded.name, folder = COALESCE(excluded.folder, folder)",
            record.project,
            record.name,
            folder,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!("DELETE FROM multi_members WHERE project = ?", record.project).execute(&mut *tx).await?;
        for (position, member) in record.members.iter().enumerate() {
            let (path, position) = (member.path.as_str(), i64::try_from(position).unwrap_or(i64::MAX));
            sqlx::query!(
                "INSERT INTO multi_members (project, path, kind, source, subfolder, position, fixed) VALUES (?, ?, ?, ?, ?, ?, ?)",
                record.project,
                path,
                member.kind,
                member.source,
                member.subfolder,
                position,
                member.fixed,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_multi_repo_project_keeps_its_members_in_order_and_its_folder() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open(dir.path()).await.expect("opens");
        let member = |path: &str, kind: &str, source: &str, subfolder: Option<&str>| MemberRecord {
            path: MemberPath::new(path).expect("valid"),
            kind: kind.into(),
            source: source.into(),
            subfolder: subfolder.map(Into::into),
            fixed: false,
        };
        let mut record = MultiProjectRecord {
            project: "silt:multi/0123456789abcdef0123456789abcdef".into(),
            name: "checkout".into(),
            folder: Some(PathBuf::from("/home/me/code/checkout")),
            members: vec![
                member("web", "repository", "github.com/acme/web", None),
                member("sdk", "subfolder", "github.com/acme/libs", Some("packages/js-sdk")),
            ],
        };
        store.set_multi_project(&record).await.expect("keeps");
        assert_eq!(store.multi_projects().await.expect("reads"), [record.clone()]);

        record.folder = None;
        record.members.remove(0);
        store.set_multi_project(&record).await.expect("keeps");
        let kept = store.multi_project(&record.project).await.expect("reads").expect("known");
        assert_eq!(kept.folder.as_deref(), Some(std::path::Path::new("/home/me/code/checkout")), "the folder stays");
        assert_eq!(kept.members, record.members);
    }
}
