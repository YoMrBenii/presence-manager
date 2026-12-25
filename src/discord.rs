//! Talks to the running Discord app over its local socket.

use std::io::{self, Read, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

/// The command's number, then the application ID and activity to show, or nothing to clear it.
pub type Command = (u64, Option<(String, Value)>);

const RETRY: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 4 });
const REFRESH: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Off,
    Connecting,
    /// Discord is not running, or went away. The worker keeps trying.
    Waiting,
    Live {
        user: String,
    },
    Rejected(String),
}

pub trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

#[derive(Debug)]
pub enum Error {
    /// The connection is gone, worth trying again.
    Lost,
    /// Discord answered with an error, so trying again would not help.
    Rejected(String),
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Lost
    }
}

pub struct Connection {
    stream: Box<dyn Stream>,
    user: String,
    nonce: u64,
}

impl Connection {
    /// Tries every socket Discord may be listening on.
    pub fn find(client_id: &str) -> Result<Self, Error> {
        #[cfg(unix)]
        for dir in [
            std::env::var_os("XDG_RUNTIME_DIR").map(Into::into),
            Some(std::env::temp_dir()),
            Some("/tmp".into()),
        ]
        .into_iter()
        .flatten()
        {
            for i in 0..10 {
                let path = dir.join(format!("discord-ipc-{i}"));
                let Ok(stream) = std::os::unix::net::UnixStream::connect(path) else { continue };
                let timeout = Some(Duration::from_secs(10));
                if stream.set_read_timeout(timeout).and(stream.set_write_timeout(timeout)).is_err()
                {
                    continue;
                }
                match Self::open(Box::new(stream), client_id) {
                    Err(Error::Lost) => continue,
                    result => return result,
                }
            }
        }
        #[cfg(windows)]
        for i in 0..10 {
            let path = format!(r"\\.\pipe\discord-ipc-{i}");
            let Ok(stream) = std::fs::File::options().read(true).write(true).open(path) else {
                continue;
            };
            match Self::open(Box::new(stream), client_id) {
                Err(Error::Lost) => continue,
                result => return result,
            }
        }
        Err(Error::Lost)
    }

    fn open(stream: Box<dyn Stream>, client_id: &str) -> Result<Self, Error> {
        let mut connection = Self { stream, user: String::new(), nonce: 0 };
        connection.send(0, &json!({ "v": 1, "client_id": client_id }))?;
        let ready = connection.receive()?;
        let user = &ready["data"]["user"];
        connection.user =
            user["global_name"].as_str().or(user["username"].as_str()).unwrap_or("you").into();
        Ok(connection)
    }

    fn set_activity(&mut self, activity: &Value) -> Result<(), Error> {
        self.nonce += 1;
        let nonce = self.nonce.to_string();
        self.send(
            1,
            &json!({
                "cmd": "SET_ACTIVITY",
                "args": { "pid": std::process::id(), "activity": activity },
                "nonce": nonce,
            }),
        )?;
        while self.receive()?["nonce"] != nonce {}
        Ok(())
    }

    /// A frame is the opcode and the length, both little endian, then JSON.
    fn send(&mut self, opcode: u32, body: &Value) -> Result<(), Error> {
        let body = body.to_string();
        let mut frame = opcode.to_le_bytes().to_vec();
        frame.extend((body.len() as u32).to_le_bytes());
        frame.extend(body.as_bytes());
        self.stream.write_all(&frame)?;
        Ok(self.stream.flush()?)
    }

    fn receive(&mut self) -> Result<Value, Error> {
        loop {
            let mut header = [0; 8];
            self.stream.read_exact(&mut header)?;
            let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
            let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
            if length > 1 << 20 {
                return Err(Error::Lost);
            }
            let mut body = vec![0; length as usize];
            self.stream.read_exact(&mut body)?;
            let body: Value = serde_json::from_slice(&body).map_err(|_| Error::Lost)?;
            match opcode {
                1 if body["evt"] == "ERROR" => {
                    let message = body["data"]["message"].as_str().unwrap_or("Unknown error");
                    return Err(Error::Rejected(message.into()));
                }
                1 => return Ok(body),
                // Codes from 4000 are refusals, anything lower is Discord closing.
                2 if body["code"].as_i64().unwrap_or(0) >= 4000 => {
                    let message = body["message"].as_str().unwrap_or("Connection refused");
                    return Err(Error::Rejected(message.into()));
                }
                2 => return Err(Error::Lost),
                3 => self.send(4, &body)?,
                _ => {}
            }
        }
    }
}

/// Keeps the wanted presence set until told otherwise. Discord removes a
/// presence by itself once the connection closes.
///
/// `status` holds the number of the newest command, so that a late answer to an
/// older one is not taken for its result.
pub fn run(
    commands: Receiver<Command>,
    status: Arc<Mutex<(u64, Status)>>,
    wake: impl Fn(),
    connect: impl Fn(&str) -> Result<Connection, Error>,
) {
    let mut number = 0;
    let mut wanted: Option<(String, Value)> = None;
    let mut connection: Option<(String, Connection)> = None;
    loop {
        // While live, sending the same presence again shows whether Discord is still there.
        let pause = match (&wanted, &connection) {
            (None, _) => Duration::from_secs(3600),
            (_, None) => RETRY,
            _ => REFRESH,
        };
        match commands.recv_timeout(pause) {
            // Only the newest command matters.
            Ok(command) => (number, wanted) = commands.try_iter().last().unwrap_or(command),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let Some((client_id, activity)) = &wanted else {
            connection = None;
            continue;
        };

        let mut open = connection.take().filter(|(id, _)| id == client_id);
        let result = (|| {
            let (_, live) = match &mut open {
                Some(open) => open,
                None => open.insert((client_id.clone(), connect(client_id)?)),
            };
            live.set_activity(activity)?;
            Ok(live.user.clone())
        })();
        let new_status = match result {
            Ok(user) => {
                connection = open;
                Status::Live { user }
            }
            Err(Error::Lost) => Status::Waiting,
            Err(Error::Rejected(message)) => {
                wanted = None;
                Status::Rejected(message)
            }
        };
        let mut current = status.lock().unwrap();
        if current.0 == number {
            current.1 = new_status;
        }
        drop(current);
        wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn write(stream: &mut TcpStream, opcode: u32, body: Value) {
        let body = body.to_string();
        stream.write_all(&opcode.to_le_bytes()).unwrap();
        stream.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
    }

    fn read(stream: &mut TcpStream) -> (u32, Value) {
        let mut header = [0; 8];
        stream.read_exact(&mut header).unwrap();
        let mut body = vec![0; u32::from_le_bytes(header[4..].try_into().unwrap()) as usize];
        stream.read_exact(&mut body).unwrap();
        (header[0].into(), serde_json::from_slice(&body).unwrap())
    }

    /// Runs `server` as a stand-in for Discord and returns the app's end.
    fn fake_discord(server: impl FnOnce(TcpStream) + Send + 'static) -> Box<dyn Stream> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        std::thread::spawn(move || server(listener.accept().unwrap().0));
        Box::new(client)
    }

    #[test]
    fn sets_a_presence_and_answers_pings() {
        let (done, finished) = std::sync::mpsc::channel();
        let stream = fake_discord(move |mut s| {
            assert_eq!(read(&mut s), (0, json!({ "v": 1, "client_id": "42" })));
            write(&mut s, 1, json!({ "evt": "READY", "data": { "user": { "username": "ben" } } }));
            let (opcode, command) = read(&mut s);
            assert_eq!((opcode, &command["cmd"]), (1, &json!("SET_ACTIVITY")));
            assert_eq!(command["args"]["activity"]["details"], "Hello");
            write(&mut s, 3, json!({ "ping": 1 }));
            assert_eq!(read(&mut s), (4, json!({ "ping": 1 })));
            write(&mut s, 1, json!({ "evt": null, "nonce": command["nonce"] }));
            done.send(()).unwrap();
        });
        let mut connection = Connection::open(stream, "42").unwrap();
        assert_eq!(connection.user, "ben");
        connection.set_activity(&json!({ "details": "Hello" })).unwrap();
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn tells_a_refusal_from_a_lost_connection() {
        let stream = fake_discord(|mut s| {
            read(&mut s);
            write(&mut s, 2, json!({ "code": 4000, "message": "Invalid Client ID" }));
        });
        let refused = Connection::open(stream, "42").err().unwrap();
        assert!(matches!(refused, Error::Rejected(m) if m == "Invalid Client ID"));

        let stream = fake_discord(|mut s| {
            read(&mut s);
        });
        assert!(matches!(Connection::open(stream, "42").err().unwrap(), Error::Lost));
    }

    /// Accepts a connection, then answers `answers` commands before hanging up.
    fn serve(mut s: TcpStream, answers: usize) {
        let (_, hello) = read(&mut s);
        write(&mut s, 1, json!({ "data": { "user": { "username": hello["client_id"] } } }));
        for _ in 0..answers {
            let (_, command) = read(&mut s);
            let bad = command["args"]["activity"] == "bad";
            let event = if bad { "ERROR" } else { "" };
            let data = json!({ "message": "No good" });
            write(&mut s, 1, json!({ "evt": event, "data": data, "nonce": command["nonce"] }));
        }
    }

    fn wait_for(status: &Mutex<(u64, Status)>, wanted: (u64, Status)) {
        for _ in 0..500 {
            if *status.lock().unwrap() == wanted {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("wanted {wanted:?}, still {:?}", status.lock().unwrap());
    }

    #[test]
    fn worker_reconnects_switches_and_reports_refusals() {
        let (send, commands) = std::sync::mpsc::channel();
        let status = Arc::new(Mutex::new((1, Status::Connecting)));
        let connections = Arc::new(Mutex::new(Vec::new()));
        std::thread::spawn({
            let (status, connections) = (status.clone(), connections.clone());
            move || {
                run(
                    commands,
                    status,
                    || {},
                    |id| {
                        let mut connections = connections.lock().unwrap();
                        connections.push(id.to_owned());
                        // Discord is closed at first, then goes away after one command.
                        match connections.len() {
                            1..=3 => Err(Error::Lost),
                            4 => Connection::open(fake_discord(|s| serve(s, 1)), id),
                            _ => Connection::open(fake_discord(|s| serve(s, 99)), id),
                        }
                    },
                )
            }
        });
        let live = |user: &str| Status::Live { user: user.into() };
        send.send((1, Some(("a".into(), json!({}))))).unwrap();
        wait_for(&status, (1, live("a")));
        // The refresh notices that the connection is gone and opens a new one.
        for _ in 0..500 {
            if connections.lock().unwrap().len() == 5 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        wait_for(&status, (1, live("a")));
        assert_eq!(connections.lock().unwrap().len(), 5);

        *status.lock().unwrap() = (2, Status::Connecting);
        send.send((2, Some(("b".into(), json!({}))))).unwrap();
        wait_for(&status, (2, live("b")));

        *status.lock().unwrap() = (3, Status::Connecting);
        send.send((3, Some(("b".into(), json!("bad"))))).unwrap();
        wait_for(&status, (3, Status::Rejected("No good".into())));

        // An answer to command 4 must not show up once command 5 was given.
        *status.lock().unwrap() = (5, Status::Off);
        send.send((4, Some(("b".into(), json!({}))))).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*status.lock().unwrap(), (5, Status::Off));
    }
}
