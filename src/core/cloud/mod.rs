//! Clean Cloud from the terminal: `cleen deploy`, `live`, `status`, `logs`,
//! `login` and `logout`. The API is `clean-cloud/system-documents/TERMINAL_API.md`;
//! the commands and their words are in `commands/cloud.rs`.

pub mod api;
pub mod bundle;
pub mod creds;
pub mod wasm_imports;
