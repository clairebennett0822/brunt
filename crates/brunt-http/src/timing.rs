use std::ops::AddAssign;
use std::time::Duration;

/// Per-phase request timings captured by the shared transport.
///
/// `dns`, `connect`, and `tls` are zero when the phase did not happen: on a
/// reused connection, for an IP address, or over plain HTTP.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PhaseTimings {
    /// Resolving the host name.
    pub dns: Duration,
    /// Opening the TCP connection.
    pub connect: Duration,
    /// Completing the TLS handshake.
    pub tls: Duration,
    /// From handing the request to an open connection until the response
    /// headers arrive. Includes uploading the request body.
    pub ttfb: Duration,
    /// From the start of the request until the response body is fully read.
    pub total: Duration,
}

impl AddAssign for PhaseTimings {
    fn add_assign(&mut self, other: Self) {
        self.dns += other.dns;
        self.connect += other.connect;
        self.tls += other.tls;
        self.ttfb += other.ttfb;
        self.total += other.total;
    }
}
