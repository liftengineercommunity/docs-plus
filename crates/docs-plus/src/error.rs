//! docs+ のエラー。MCP では `isError: true` ＋ `code` ＋直し方で返す（MCP_DESIGN 3章）。

use serde::Serialize;

/// エラーの種類。AI が1回の往復で直せるよう、何をすればよいかが分かる単位で分ける。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// 引数が不正（パス・作法・必須項目など）
    InvalidArgument,
    /// 文書が無い・既にある
    NotFound,
    AlreadyExists,
    /// base が今の内容と一致しない（読み直しが要る）
    Conflict,
    /// 秘密情報らしき文字列がある
    SecretDetected,
    /// 人間の判断がまだ・判断に反する
    NeedsDecision,
    /// git の操作に失敗した（fetch・push・merge など）
    Git,
    /// それ以外（入出力・DB など）
    Internal,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub code: Code,
    pub message: String,
}

impl Error {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(Code::InvalidArgument, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(Code::Internal, message)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::internal(format!("状態 DB の操作に失敗しました: {e}"))
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::internal(format!("入出力に失敗しました: {e}"))
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::internal(format!("JSON の変換に失敗しました: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, Error>;
