use icmp_socket2::{
    AsyncIcmpSocket, IcmpSocket4, Icmpv4Message, Icmpv4Packet,
    packet::{WithEchoRequest, WithTimestampRequest},
};
use jiff::Timestamp;
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr},
    time::{Duration, Instant},
};
use tokio::time::{interval, sleep_until};

const INTERVAL: Duration = Duration::from_millis(500);
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Echo,
    Timestamps,
}

pub struct Reply {
    pub rtt: Duration,
    pub timestamps: Option<Timestamps>,
}

/// RFC 792 timestamps: milliseconds since midnight UTC.
pub struct Timestamps {
    originate: u32,
    receive: u32,
    transmit: u32,
}

/// Sends `count` requests and collects the replies. Needs a raw socket.
pub async fn ping(peer: Ipv4Addr, kind: Kind, count: u16) -> io::Result<Vec<Reply>> {
    let mut socket = IcmpSocket4::new()?.into_tokio()?;
    #[cfg(target_os = "linux")]
    socket.set_allowed_types(&[0, 14])?;
    // Raw sockets see every reply this host receives, including other probes'.
    let identifier = fastrand::u16(..);
    let mut pending: HashMap<u16, (Instant, u32)> = HashMap::new();
    let mut replies = Vec::new();
    let mut ticks = interval(INTERVAL);
    let mut sent = 0;
    let deadline = tokio::time::Instant::now() + INTERVAL * u32::from(count) + REPLY_TIMEOUT;

    while sent < count || !pending.is_empty() {
        tokio::select! {
            _ = ticks.tick(), if sent < count => {
                let nonce = match kind {
                    Kind::Echo => fastrand::u32(..),
                    Kind::Timestamps => since_midnight_ms(),
                };
                let packet = match kind {
                    Kind::Echo => Icmpv4Packet::with_echo_request(
                        identifier, sent, nonce.to_be_bytes().to_vec(),
                    ),
                    Kind::Timestamps => Icmpv4Packet::with_timestamp_request(
                        identifier, sent, nonce, 0, 0,
                    ),
                }
                .map_err(io::Error::other)?;
                let sent_at = Instant::now();
                socket.send_to(peer, packet).await?;
                pending.insert(sent, (sent_at, nonce));
                sent += 1;
            }
            received = socket.rcv_from_with_meta() => {
                let received = match received {
                    Ok(received) => received,
                    Err(error) if error.kind() == io::ErrorKind::InvalidData => continue,
                    Err(error) => return Err(error),
                };
                let from = received.peer.as_socket().map(|address| address.ip());
                if from != Some(IpAddr::V4(peer)) {
                    continue;
                }
                let (id, sequence, nonce, timestamps) = match (kind, received.packet.message) {
                    (Kind::Echo, Icmpv4Message::EchoReply { identifier, sequence, payload }) => {
                        let Ok(nonce) = payload.try_into() else { continue };
                        (identifier, sequence, u32::from_be_bytes(nonce), None)
                    }
                    (Kind::Timestamps, Icmpv4Message::TimestampReply {
                        identifier, sequence, originate, receive, transmit,
                    }) => {
                        let timestamps = Timestamps { originate, receive, transmit };
                        (identifier, sequence, originate, Some(timestamps))
                    }
                    _ => continue,
                };
                let expected = pending.get(&sequence).copied();
                if let Some((sent_at, expected)) = expected
                    && id == identifier
                    && nonce == expected
                {
                    pending.remove(&sequence);
                    let rtt = received.received_at.saturating_duration_since(sent_at);
                    replies.push(Reply { rtt, timestamps });
                }
            }
            () = sleep_until(deadline) => break,
        }
    }
    Ok(replies)
}

/// Whether the remote clock counts milliseconds and advances like ours. Its
/// offset doesn't matter, since one-way delay only looks at changes. Some hosts
/// send zeros, other units or swapped bytes.
pub fn follow_a_clock(replies: &[Reply]) -> bool {
    let timestamps: Vec<_> = replies
        .iter()
        .filter_map(|reply| reply.timestamps.as_ref())
        .collect();
    let (Some(first), Some(last)) = (timestamps.first(), timestamps.last()) else {
        return false;
    };
    let elapsed = |from: u32, to: u32| (i64::from(to) - i64::from(from)).rem_euclid(DAY_MS);
    let ours = elapsed(first.originate, last.originate);
    let theirs = elapsed(first.receive, last.receive);
    (ours - theirs).abs() < 500
        && timestamps
            .iter()
            .all(|t| i64::from(t.receive.max(t.transmit)) < DAY_MS)
}

fn since_midnight_ms() -> u32 {
    Timestamp::now().as_millisecond().rem_euclid(DAY_MS) as u32
}
