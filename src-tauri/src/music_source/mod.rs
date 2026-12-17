//! 各平台在线音源（独立、可插拔）。
//!
//! 每个平台一个模块，模块内只声明自己的搜索实现、LX 脚本路径与音质信息；
//! 新增平台 = 新增模块文件 + 在 [`registry`] 追加一行，单个平台失败不会影响其它音源。

use crate::music_source_adaptor::SourcePlugin;

pub mod kugou;
pub mod kuwo;
pub mod netease;
pub mod qq;

pub fn registry() -> Vec<SourcePlugin> {
    vec![
        netease::plugin(),
        qq::plugin(),
        kuwo::plugin(),
        kugou::plugin(),
    ]
}

