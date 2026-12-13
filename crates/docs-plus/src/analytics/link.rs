//! 検索と get の結びつけ（#29 で中身を足す）。

/// 直前の検索の結果。
#[derive(Debug, Clone)]
pub struct LastSearch {
    pub query: Option<String>,
    pub paths: Vec<String>,
    pub at_ms: i64,
}
