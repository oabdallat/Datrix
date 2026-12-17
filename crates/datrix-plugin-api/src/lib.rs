//! Wire protocol between the Datrix host and a driver plugin process.
//!
//! Frames are `u32` little-endian length + postcard payload, over the plugin's stdin/stdout.
//! One plugin process serves exactly one connection, so a crash only ever loses that connection.
//! Plugins must never write anything else to stdout.

use datrix_core::{Batch, Canceller, ColumnInfo, Connection, ConnectionConfig, Driver, FieldKind, ForeignKey, ResultSet, StreamEnd, TableInfo, TableRef};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// Newest protocol this build speaks. v3 adds streaming (`Stream`/`Continue`, `Batch`/`End`), v4 adds
/// `Objects`, v5 adds `Cancel`. New variants are appended, so an older plugin (down to [`MIN_PROTOCOL`]) still works:
/// the host just avoids requests it would not understand.
pub const PROTOCOL: u32 = 5;
pub const MIN_PROTOCOL: u32 = 2;
/// First protocol with streaming results.
pub const STREAM_PROTOCOL: u32 = 3;
/// First protocol with the `Objects` request.
pub const OBJECTS_PROTOCOL: u32 = 4;
/// First protocol with the `Cancel` request.
pub const CANCEL_PROTOCOL: u32 = 5;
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
    Columns(TableRef),
    Close,
    ForeignKeys,
    /// Run `sql` and answer with `Batch` frames, one at a time: after each, the host sends
    /// `Continue(true)` for more or `Continue(false)` to stop. Ends with `End` (or `Err`).
    Stream { sql: String, limit: u64 },
    Continue(bool),
    /// Protocol 4+.
    Objects,
    /// Protocol 5+. Stop the running statement on the server. The one request sent while another is running, and the one
    /// without a reply: the statement's own reply (usually an error) is the answer.
    Cancel,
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

/// How long a statement may go on after the host is gone before the plugin gives up on cancelling it.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// Reads requests on a thread of its own, so `Cancel` gets through while a statement runs. When the host is gone (it quit
/// or crashed) it cancels what still runs: a server often finishes a statement whose client has left.
fn requests(canceller: Arc<Mutex<Option<Canceller>>>, busy: Arc<Mutex<bool>>) -> mpsc::Receiver<Request> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let cancel = || {
            let c = canceller.lock().unwrap_or_else(|e| e.into_inner()).clone();
            c.map(|c| c()).is_some()
        };
        let mut stdin = io::stdin().lock();
        while let Ok(req) = read_frame::<_, Request>(&mut stdin) {
            match req {
                Request::Cancel => {
                    // A driver that cannot cancel: ending the process is all there is, and the host reconnects. Not once the
                    // reply is on its way (the lock keeps it back): the host would not know why the next request fails.
                    let busy = busy.lock().unwrap_or_else(|e| e.into_inner());
                    if *busy && !cancel() {
                        std::process::exit(1);
                    }
                }
                req => {
                    *busy.lock().unwrap_or_else(|e| e.into_inner()) = true;
                    if tx.send(req).is_err() {
                        return;
                    }
                }
            }
        }
        drop(tx); // an idle plugin ends here, with `serve`
        for _ in 0..LAST_WORDS.as_secs() {
            std::thread::sleep(Duration::from_millis(200));
            cancel();
            std::thread::sleep(Duration::from_millis(800));
        }
        std::process::exit(1);
    });
    rx
}

/// Entry point for a plugin executable: `fn main() { datrix_plugin_api::serve(&MyDriver) }`.
pub fn serve(driver: &dyn Driver) {
    let mut stdout = io::stdout().lock();
    let canceller = Arc::new(Mutex::new(None));
    let busy = Arc::new(Mutex::new(false));
    let requests = requests(canceller.clone(), busy.clone());
    let done = || *busy.lock().unwrap_or_else(|e| e.into_inner()) = false;
    let mut conn: Option<Box<dyn Connection>> = None;
    while let Ok(req) = requests.recv() {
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
                    *canceller.lock().unwrap_or_else(|e| e.into_inner()) = c.canceller();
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
                    match requests.recv() {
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
                done();
                if write_frame(&mut stdout, &last).is_err() {
                    break;
                }
                continue;
            }
            Request::Continue(_) => err("unexpected Continue"),
            Request::Cancel => continue, // never gets here: `requests` handles it
            Request::Close => break,
        };
        done();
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

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// One sample of every request and response (and every `Value` / `FieldKind`), in wire form.
    /// Fields are positional in postcard, so reordering a variant or struct field in `datrix-core` or here
    /// changes these bytes without any compile error. If this test fails you changed the wire format:
    /// bump `PROTOCOL` (or make the change append-only), then regenerate with `GOLDEN_PRINT=1 cargo test -p
    /// datrix-plugin-api golden -- --nocapture` and paste the new table.
    #[test]
    fn golden_wire_bytes() {
        use datrix_core::{DbObject, Value};
        let cfg = ConnectionConfig { name: "n".into(), driver: "d".into(), options: [("k".to_string(), "v".to_string())].into() };
        let rs = ResultSet {
            columns: vec!["a".into()],
            rows: vec![vec![Value::Null, Value::Int(-2), Value::Float(1.5), Value::Text("t".into()), Value::Blob(vec![1, 2])]],
            affected: Some(3),
            elapsed_ms: 4,
            truncated: true,
        };
        let fields: Vec<WireField> = [FieldKind::Text, FieldKind::Number, FieldKind::Password, FieldKind::File, FieldKind::Toggle]
            .into_iter()
            .map(|kind| WireField { key: "k".into(), label: "l".into(), kind, default: "d".into() })
            .collect();
        let reqs: Vec<(&str, Request)> = vec![
            ("req.hello", Request::Hello),
            ("req.connect", Request::Connect(cfg)),
            ("req.execute", Request::Execute { sql: "s".into(), limit: 5 }),
            ("req.tables", Request::Tables),
            ("req.columns", Request::Columns("t".into())),
            ("req.close", Request::Close),
            ("req.foreign_keys", Request::ForeignKeys),
            ("req.stream", Request::Stream { sql: "s".into(), limit: 5 }),
            ("req.continue", Request::Continue(true)),
            ("req.objects", Request::Objects),
            ("req.cancel", Request::Cancel),
        ];
        let resps: Vec<(&str, Response)> = vec![
            ("resp.hello", Response::Hello { protocol: PROTOCOL, id: "i".into(), name: "N".into(), fields }),
            ("resp.ok", Response::Ok),
            ("resp.result", Response::Result(rs.clone())),
            ("resp.tables", Response::Tables(vec![TableInfo { name: "t".into(), is_view: true }])),
            ("resp.columns", Response::Columns(vec![ColumnInfo { name: "c".into(), data_type: "int".into(), nullable: true, primary_key: false }])),
            ("resp.err", Response::Err("e".into())),
            ("resp.foreign_keys", Response::ForeignKeys(vec![ForeignKey { table: "t".into(), columns: vec!["a".into()], ref_table: "r".into(), ref_columns: vec!["b".into()] }])),
            ("resp.batch", Response::Batch(Batch { columns: vec!["a".into()], rows: rs.rows.clone() })),
            ("resp.end", Response::End(StreamEnd { affected: Some(1), elapsed_ms: 2, truncated: true })),
            ("resp.objects", Response::Objects(vec![DbObject::new("k", "s", "n", "d", "ddl")])),
        ];
        let mut got: Vec<(String, String)> = reqs.iter().map(|(n, r)| (n.to_string(), hex(&postcard::to_stdvec(r).unwrap()))).collect();
        got.extend(resps.iter().map(|(n, r)| (n.to_string(), hex(&postcard::to_stdvec(r).unwrap()))));
        if std::env::var("GOLDEN_PRINT").is_ok() {
            for (n, h) in &got {
                println!("(\"{n}\", \"{h}\"),");
            }
        }
        let golden: &[(&str, &str)] = GOLDEN;
        // A dotted name without a schema: the leading dot keeps it apart from table `0` in schema `v1`.
        assert_eq!(hex(&postcard::to_stdvec(&Request::Columns(TableRef::new("", "v1.0"))).unwrap()), "04052e76312e30");
        assert_eq!(got.len(), golden.len(), "a request/response variant was added or removed: update GOLDEN and PROTOCOL");
        for ((n, h), (gn, gh)) in got.iter().zip(golden) {
            assert_eq!((n.as_str(), h.as_str()), (*gn, *gh), "wire bytes of {n} changed: bump PROTOCOL if this was intended, then regenerate GOLDEN");
        }
    }

    const GOLDEN: &[(&str, &str)] = &[
        ("req.hello", "00"),
        ("req.connect", "01016e016401016b0176"),
        ("req.execute", "02017305"),
        ("req.tables", "03"),
        ("req.columns", "040174"),
        ("req.close", "05"),
        ("req.foreign_keys", "06"),
        ("req.stream", "07017305"),
        ("req.continue", "0801"),
        ("req.objects", "09"),
        ("req.cancel", "0a"),
        ("resp.hello", "00050169014e05016b016c000164016b016c010164016b016c020164016b016c030164016b016c040164"),
        ("resp.ok", "01"),
        ("resp.result", "02010161010500010302000000000000f83f0301740402010201030401"),
        ("resp.tables", "0301017401"),
        ("resp.columns", "0401016303696e740100"),
        ("resp.err", "050165"),
        ("resp.foreign_keys", "060101740101610172010162"),
        ("resp.batch", "07010161010500010302000000000000f83f03017404020102"),
        ("resp.end", "0801010201"),
        ("resp.objects", "0901016b0173016e01640364646c"),
    ];
}
