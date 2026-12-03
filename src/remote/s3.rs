//! Amazon S3 and S3-compatible storage. (Being written.)

use std::sync::Arc;

use async_trait::async_trait;

use super::{AnyRead, AnyWrite, Backend, Caps, ConnectSpec, Console, Entry, Error, Progress, Prompter, Result};

pub struct S3Backend;

impl S3Backend {
    pub async fn connect(_spec: &ConnectSpec, _console: Console, _prompter: Arc<dyn Prompter>) -> Result<Self> {
        Err(Error::unsupported("S3 is not written yet"))
    }
}

#[async_trait]
impl Backend for S3Backend {
    fn caps(&self) -> Caps { Caps::default() }
    async fn home(&mut self) -> Result<String> { Ok("/".into()) }
    async fn list(&mut self, _path: &str) -> Result<Vec<Entry>> { Ok(vec![]) }
    async fn stat(&mut self, _path: &str) -> Result<Option<Entry>> { Ok(None) }
    async fn mkdir(&mut self, _path: &str) -> Result<()> { Ok(()) }
    async fn remove_file(&mut self, _path: &str) -> Result<()> { Ok(()) }
    async fn remove_dir(&mut self, _path: &str) -> Result<()> { Ok(()) }
    async fn rename(&mut self, _from: &str, _to: &str) -> Result<()> { Ok(()) }
    async fn download(&mut self, _path: &str, _offset: u64, _out: AnyWrite<'_>, _progress: &Progress) -> Result<()> { Ok(()) }
    async fn upload(&mut self, _path: &str, _offset: u64, _input: AnyRead<'_>, _size: u64, _progress: &Progress) -> Result<()> { Ok(()) }
    async fn disconnect(&mut self) {}
}
