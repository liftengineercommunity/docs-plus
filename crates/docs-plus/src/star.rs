//! スター（文書に付ける自分用の目印。OPEN_DECISIONS #18・SPEC 5.10）。
//!
//! - ローカルの状態 DB（`star` テーブル）に持つ。見えるのは自分が付けたスターだけ。
//! - 付けられるのは、ローカルの公開ブランチの索引にある文書だけ。
//! - 外すのと一覧は、公開ブランチから消えた文書のスターにもできる。消えた文書のスターは自動では消さず、
//!   一覧で `doc: null` として見せる（利用者が外すか決める）。

use serde::Serialize;

use crate::app::{AsOf, DocsPlus, iso8601};
use crate::error::{Code, Error, Result};
use crate::index::DocSummary;
use crate::paths;
use crate::state::{self, now_ms};

#[derive(Debug, Clone, Serialize)]
pub struct StarResult {
    pub path: String,
    /// 付けた時刻（ISO 8601、UTC）。すでに付いていたなら、最初に付けた時刻
    pub starred_at: String,
    /// すでに付いていたか（そのときは何も変えていない）
    pub already_starred: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnstarResult {
    pub path: String,
    /// 付いていたスターを外したか（付いていなければ false）
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StarredDoc {
    pub path: String,
    /// 付けた時刻（ISO 8601、UTC）
    pub starred_at: String,
    /// 文書の概要。ローカルの公開ブランチに無くなっていれば null
    pub doc: Option<DocSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StarsResult {
    /// 付けた時刻が新しい順
    pub stars: Vec<StarredDoc>,
}

impl DocsPlus {
    /// 文書にスターを付ける。ローカルの公開ブランチに無い文書には付けない。
    pub fn star(&self, path: &str) -> Result<(StarResult, AsOf)> {
        paths::validate_doc_path(path)?;
        let idx = self.index()?;
        if idx.get(path).is_none() {
            return Err(Error::new(
                Code::NotFound,
                format!(
                    "文書が見つかりません: {path}（公開ブランチ {} の {}/ にありません）。パスは文書フォルダからの相対パスで書きます（例: ops/oncall.md）。docs-plus list で探せます",
                    self.cfg.public_branch, self.cfg.docs_dir
                ),
            ));
        }
        let (star, added) = self.with_conn(|c| state::add_star(c, path, now_ms()))?;
        Ok((
            StarResult {
                path: star.path,
                starred_at: iso8601(star.starred_at_ms),
                already_starred: !added,
            },
            self.as_of(&idx)?,
        ))
    }

    /// スターを外す。付いていなくてもエラーにしない。
    pub fn unstar(&self, path: &str) -> Result<(UnstarResult, AsOf)> {
        paths::validate_doc_path(path)?;
        let removed = self.with_conn(|c| state::remove_star(c, path))?;
        let idx = self.index()?;
        Ok((
            UnstarResult {
                path: path.to_string(),
                removed,
            },
            self.as_of(&idx)?,
        ))
    }

    /// 自分が付けたスターの一覧。
    pub fn stars(&self) -> Result<(StarsResult, AsOf)> {
        let idx = self.index()?;
        let stars = self
            .with_conn(state::list_stars)?
            .into_iter()
            .map(|s| StarredDoc {
                doc: idx.get(&s.path).map(|d| d.summary()),
                starred_at: iso8601(s.starred_at_ms),
                path: s.path,
            })
            .collect();
        Ok((StarsResult { stars }, self.as_of(&idx)?))
    }
}
