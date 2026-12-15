use irtt_client::{
    AsyncClient, Authentication, ClientConfig, ClientError, ClientEvent, HmacKey,
    NegotiationPolicy, OpenOutcome, OpenPolicy, SendProbeError, SessionRequest,
};
use std::{future::poll_fn, net::SocketAddr, time::Duration};
use tokio::time::{interval, sleep_until, timeout};

const INTERVAL: Duration = Duration::from_millis(500);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

pub struct Session {
    pub rtts: Vec<Duration>,
    /// Replies that carried delays for both directions.
    pub one_way: usize,
    pub sent: usize,
    pub closed_by_server: bool,
}

/// Opens the session unravel would (strict negotiation, no duration limit, two
/// probes a second), sends `count` probes and closes it.
pub async fn measure(
    endpoint: SocketAddr,
    authentication: Option<&str>,
    count: usize,
) -> Result<Session, ClientError> {
    let config = ClientConfig {
        request: SessionRequest {
            duration: None,
            interval: INTERVAL,
            ..Default::default()
        },
        open: OpenPolicy {
            negotiation: NegotiationPolicy::Strict,
            ..Default::default()
        },
        auth: authentication.map_or(Authentication::Unauthenticated, |key| {
            Authentication::Hmac(HmacKey::new(key.as_bytes()))
        }),
        ..Default::default()
    };
    let mut client = AsyncClient::connect(&endpoint.to_string(), config).await?;
    let mut session = Session {
        rtts: Vec::with_capacity(count),
        one_way: 0,
        sent: 0,
        closed_by_server: false,
    };
    let OpenOutcome::Started(_) = client.open().await? else {
        // Only a no-test request ends this way, and this isn't one.
        session.closed_by_server = true;
        return Ok(session);
    };

    let mut ticks = interval(INTERVAL);
    while session.sent < count || client.has_pending_probes() {
        let deadline = client.next_probe_timeout_deadline();
        let events = tokio::select! {
            _ = ticks.tick(), if session.sent < count => {
                session.sent += 1;
                match client.send_probe().await {
                    Ok(_) => Vec::new(),
                    Err(SendProbeError::AfterCommit { .. }) => Vec::new(),
                    Err(SendProbeError::NotCommitted(error)) => return Err(error),
                }
            }
            events = poll_fn(|cx| client.poll_recv(cx)) => events?,
            () = sleep_until(deadline.unwrap_or_else(std::time::Instant::now).into()),
                if deadline.is_some() => client.poll_timeouts()?,
        };
        for event in events {
            if let ClientEvent::EchoReply { rtt, one_way, .. } = event {
                session.rtts.push(rtt.raw);
                session.one_way += usize::from(one_way.is_some_and(|delay| {
                    delay.client_to_server.is_some() && delay.server_to_client.is_some()
                }));
            }
        }
        if client.is_peer_closed() {
            session.closed_by_server = true;
            return Ok(session);
        }
    }
    // The server would expire the session anyway, so a failed close is fine.
    let _ = timeout(CLOSE_TIMEOUT, client.close()).await;
    Ok(session)
}
