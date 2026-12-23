//! The line to the web server: TLS over one connection, with a time limit on everything.

use rustls::{ServerConfig, ServerConnection};
use screen_hand::wire::{Bad, FromHand, Reader, ToHand, Wire};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const WRITE: Duration = Duration::from_secs(5);
const LAST: Duration = Duration::from_secs(1);

/// The other side is no longer there.
#[derive(Debug)]
pub struct Gone;

pub struct Line {
    tls: ServerConnection,
    tcp: TcpStream,
    reader: Reader<ToHand>,
}

impl Line {
    /// Answers the TLS greeting, `limit` for all of it, however slowly it trickles in.
    pub fn open(tcp: TcpStream, config: &Arc<ServerConfig>, limit: Duration) -> Result<Line, Gone> {
        let until = Instant::now() + limit;
        let _ = tcp.set_nodelay(true);
        tcp.set_write_timeout(Some(WRITE)).map_err(|_| Gone)?;
        let tls = ServerConnection::new(Arc::clone(config)).map_err(|_| Gone)?;
        let mut line = Line {
            tls,
            tcp,
            reader: Reader::default(),
        };
        while line.tls.is_handshaking() {
            if Instant::now() >= until {
                return Err(Gone);
            }
            line.listen(Duration::from_millis(200))?;
        }
        Ok(line)
    }

    /// Waits up to `wait` for something to come in and takes it.
    pub fn listen(&mut self, wait: Duration) -> Result<(), Gone> {
        self.tcp.set_read_timeout(Some(wait)).map_err(|_| Gone)?;
        match self.tls.read_tls(&mut self.tcp) {
            Ok(0) => return Err(Gone),
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(_) => return Err(Gone),
        }
        let state = self.tls.process_new_packets();
        // Also after an error: TLS says why it hangs up.
        let sent = self.flush();
        let state = state.map_err(|_| Gone)?;
        sent?;
        let mut left = state.plaintext_bytes_to_read();
        let mut piece = Zeroizing::new(vec![0u8; left.min(16 * 1024)]);
        while left > 0 {
            match self.tls.reader().read(&mut piece) {
                Ok(n) if n > 0 => {
                    self.reader.feed(piece.get(..n).unwrap_or_default());
                    left = left.saturating_sub(n);
                }
                _ => return Err(Gone),
            }
        }
        // What came before a goodbye doesn't count any more: a line that closes is a line that is gone.
        if state.peer_has_closed() {
            return Err(Gone);
        }
        Ok(())
    }

    pub fn next_message(&mut self) -> Result<Option<ToHand>, Bad> {
        self.reader.next_message()
    }

    pub fn say(&mut self, message: &FromHand) -> Result<(), Gone> {
        self.tls
            .writer()
            .write_all(&message.bytes())
            .map_err(|_| Gone)?;
        self.flush()
    }

    /// Says one more thing and hangs up. What still comes in is read and thrown away for a moment: hanging up on
    /// unread bytes would make the network drop our last word on its way.
    pub fn last_word(&mut self, message: &FromHand) {
        if self.say(message).is_ok() {
            self.tls.send_close_notify();
            let _ = self.flush();
        }
        let _ = self.tcp.shutdown(Shutdown::Write);
        let until = Instant::now() + LAST;
        let mut rest = [0u8; 4096];
        while Instant::now() < until && self.tcp.set_read_timeout(Some(LAST)).is_ok() {
            if !matches!(self.tcp.read(&mut rest), Ok(n) if n > 0) {
                break;
            }
        }
    }

    fn flush(&mut self) -> Result<(), Gone> {
        while self.tls.wants_write() {
            self.tls.write_tls(&mut self.tcp).map_err(|_| Gone)?;
        }
        Ok(())
    }
}
