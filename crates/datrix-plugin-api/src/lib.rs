//! Wire protocol between the Datrix host and a driver plugin process.
//!
//! Frames are `u32` little-endian length + postcard payload, over the plugin's stdin/stdout.
//! One plugin process serves exactly one connection, so a crash only ever loses that connection.
//! Plugins must never write anything else to stdout.

use datrix_core::{Batch, ColumnInfo, Connection, ConnectionConfig, Driver, FieldKind, ForeignKey, ResultSet, StreamEnd, TableInfo};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{self, Read, Write};

/// v3 adds streaming (`Stream`/`Continue`, `Batch`/`End`). New variants are appended, so a v2
/// plugin still works: the host just falls back to `Execute` for it.
pub const PROTOCOL: u32 = 4;
pub const MIN_PROTOCOL: u32 = 2;
/// Largest frame accepted from either side; stops a buggy/malicious peer from forcing huge allocations.
pub const MAX_FRAME: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireField {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    pub default: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    Hello,
    Connect(ConnectionConfig),
    Execute { sql: String, limit: u64 },
    Tables,
    Columns(String),
    Close,
    ForeignKeys,
    /// Run `sql` and answer with `Batch` frames, one at a time: after each, the host sends
    /// `Continue(true)` for more or `Continue(false)` to stop. Ends with `End` (or `Err`).
    Stream { sql: String, limit: u64 },
    Continue(bool),
    /// Protocol 4+.
    Objects,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Hello { protocol: u32, id: String, name: String, fields: Vec<WireField> },
    Ok,
    Result(ResultSet),
    Tables(Vec<TableInfo>),
    Columns(Vec<ColumnInfo>),
    Err(String),
    ForeignKeys(Vec<ForeignKey>),
    Batch(Batch),
    End(StreamEnd),
    Objects(Vec<datrix_core::DbObject>),
}

pub fn write_frame<W: Write, T: Serialize>(w: &mut W, msg: &T) -> io::Result<()> {
    let bytes = postcard::to_stdvec(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

pub fn read_frame<R: Read, T: DeserializeOwned>(r: &mut R) -> io::Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    postcard::from_bytes(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Entry point for a plugin executable: `fn main() { datrix_plugin_api::serve(&MyDriver) }`.
pub fn serve(driver: &dyn Driver) {
    let (mut stdin, mut stdout) = (io::stdin().lock(), io::stdout().lock());
    let mut conn: Option<Box<dyn Connection>> = None;
    while let Ok(req) = read_frame::<_, Request>(&mut stdin) {
        let err = |m: &str| Response::Err(m.to_string());
        let resp = match req {
            Request::Hello => Response::Hello {
                protocol: PROTOCOL,
                id: driver.id().into(),
                name: driver.display_name().into(),
                fields: driver
                    .fields()
                    .into_iter()
                    .map(|f| WireField { key: f.key.into(), label: f.label.into(), kind: f.kind, default: f.default.into() })
                    .collect(),
            },
            Request::Connect(cfg) => match driver.connect(&cfg) {
                Ok(c) => {
                    conn = Some(c);
                    Response::Ok
                }
                Err(e) => Response::Err(e.to_string()),
            },
            Request::Execute { sql, limit } => match conn.as_mut() {
                Some(c) => c
                    .execute(&sql, limit as usize)
                    .map_or_else(|e| Response::Err(e.to_string()), Response::Result),
                None => err("not connected"),
            },
            Request::Tables => match conn.as_mut() {
                Some(c) => c.tables().map_or_else(|e| Response::Err(e.to_string()), Response::Tables),
                None => err("not connected"),
            },
            Request::Objects => match conn.as_mut() {
                Some(c) => c.objects().map_or_else(|e| Response::Err(e.to_string()), Response::Objects),
                None => err("not connected"),
            },
            Request::Columns(t) => match conn.as_mut() {
                Some(c) => c.columns(&t).map_or_else(|e| Response::Err(e.to_string()), Response::Columns),
                None => err("not connected"),
            },
            Request::ForeignKeys => match conn.as_mut() {
                Some(c) => c.foreign_keys().map_or_else(|e| Response::Err(e.to_string()), Response::ForeignKeys),
                None => err("not connected"),
            },
            Request::Stream { sql, limit } => {
                let Some(c) = conn.as_mut() else {
                    if write_frame(&mut stdout, &err("not connected")).is_err() {
                        break;
                    }
                    continue;
                };
                let mut broken = false;
                let r = c.stream(&sql, limit as usize, &mut |b| {
                    if write_frame(&mut stdout, &Response::Batch(b)).is_err() {
                        broken = true;
                        return std::ops::ControlFlow::Break(());
                    }
                    match read_frame::<_, Request>(&mut stdin) {
                        Ok(Request::Continue(true)) => std::ops::ControlFlow::Continue(()),
                        Ok(_) => std::ops::ControlFlow::Break(()),
                        Err(_) => {
                            broken = true;
                            std::ops::ControlFlow::Break(())
                        }
                    }
                });
                if broken {
                    break;
                }
                let last = r.map_or_else(|e| Response::Err(e.to_string()), Response::End);
                if write_frame(&mut stdout, &last).is_err() {
                    break;
                }
                continue;
            }
            Request::Continue(_) => err("unexpected Continue"),
            Request::Close => break,
        };
        if write_frame(&mut stdout, &resp).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &Request::Execute { sql: "select 1".into(), limit: 5 }).unwrap();
        match read_frame::<_, Request>(&mut buf.as_slice()).unwrap() {
            Request::Execute { sql, limit } => assert_eq!((sql.as_str(), limit), ("select 1", 5)),
            _ => panic!(),
        }
    }

    #[test]
    fn oversized_frame_rejected() {
        let mut bytes = (MAX_FRAME as u32 + 1).to_le_bytes().to_vec();
        bytes.extend([0; 8]);
        assert!(read_frame::<_, Request>(&mut bytes.as_slice()).is_err());
    }
}
