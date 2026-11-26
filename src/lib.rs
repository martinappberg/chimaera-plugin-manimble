//! Manimble for Chimaera (plugin API 0.2): a Manimble deck's files open with
//! their rendered slides beside the code, and agents see the slides they
//! write (`manimble_slides`). The pictures come from Manimble's own engine,
//! started as a job by `driver.py`; the component only reads what it wrote.

pub mod deck;
pub mod plugin;
pub mod view;

use plugin::Manimble;
chimaera_plugin_api::export!(Manimble);
