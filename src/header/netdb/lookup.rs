use alloc::{string::ToString, vec::Vec};
use core::{net::Ipv4Addr, str::FromStr};

use crate::{
    error::Errno,
    out::Out,
    platform::{Pal, PalSocket, Sys},
};

use crate::header::{
    bits_arpainet::htons,
    errno::{EAGAIN, EBADMSG, EINPROGRESS, EINTR, EINVAL, EIO, ENOSYS, ETIMEDOUT},
    netinet_in::{IPPROTO_TCP, IPPROTO_UDP, in_addr, sockaddr_in},
    poll::{POLLIN, POLLOUT, pollfd},
    sys_socket::constants::{
        AF_INET, MSG_NOSIGNAL, SO_ERROR, SOCK_CLOEXEC, SOCK_DGRAM, SOCK_NONBLOCK, SOCK_STREAM,
        SOL_SOCKET,
    },
    time::{self, timespec},
};

use super::{
    dns::{Dns, DnsAnswer, DnsQuery, valid_name},
    sys::get_dns_servers,
};

pub type LookupHost = Vec<in_addr>;

/// Attempts at the whole list of servers (`RES_DFLRETRY` 2).
const ATTEMPTS: u32 = 2;
/// Time a server gets for its answer, in milliseconds (`RES_TIMEOUT` 5 s).
const SEND_TIMEOUT_MS: i64 = 5_000;
/// Room for a reply: longer than a datagram of the network service (800
/// bytes) and than a reply without EDNS (512).
const REPLY_SIZE: usize = 1_024;

/// The socket of one lookup, closed on every path.
struct Socket(i32);

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = Sys::close(self.0);
    }
}

fn monotonic_ms() -> i64 {
    let mut now = timespec::default();
    let _ = Sys::clock_gettime(time::constants::CLOCK_MONOTONIC, Out::from_mut(&mut now));
    i64::from(now.tv_sec) * 1_000 + i64::from(now.tv_nsec) / 1_000_000
}

/// 16 random bits for the transaction number (RFC 5452, 9.2), from the
/// system's generator and from nothing else: a number from the clock would be
/// one that an attacker can guess. None when the process has no source of
/// entropy; a wait for the first seed that a signal handler ended goes on.
fn transaction_id() -> Option<u16> {
    let mut bytes = [0u8; 2];
    loop {
        match Sys::getrandom(&mut bytes, 0) {
            Ok(2) => return Some(u16::from_ne_bytes(bytes)),
            Err(Errno(EINTR)) => continue,
            _ => return None,
        }
    }
}

fn socket_address(server: u32) -> [u8; size_of::<sockaddr_in>()] {
    let mut dest = [0_u8; size_of::<sockaddr_in>()];
    *plain::from_mut_bytes(&mut dest).unwrap() = sockaddr_in {
        sin_family: u16::try_from(AF_INET).expect("AF_INET is positive and below u16::MAX"),
        sin_port: htons(53),
        sin_addr: in_addr { s_addr: server },
        ..Default::default()
    };
    dest
}

impl Socket {
    fn wait(&self, events: i16, deadline: i64) -> Result<(), Errno> {
        loop {
            let left = deadline - monotonic_ms();
            if left <= 0 {
                return Err(Errno(ETIMEDOUT));
            }
            let mut entry = pollfd {
                fd: self.0,
                events,
                revents: 0,
            };
            // SAFETY: `entry` is one valid poll descriptor.
            let ready = unsafe { crate::header::poll::poll(&mut entry, 1, left as i32) };
            if ready > 0 {
                return Ok(());
            }
            if ready == 0 {
                return Err(Errno(ETIMEDOUT));
            }
            let error = crate::platform::ERRNO.get();
            if error != EINTR {
                return Err(Errno(error));
            }
        }
    }

    fn receive(&self, mut bytes: &mut [u8], deadline: i64) -> Result<(), Errno> {
        while !bytes.is_empty() {
            self.wait(POLLIN, deadline)?;
            match Sys::recvfrom(self.0, Out::from_mut(&mut *bytes), 0, None) {
                Ok((0, _)) => return Err(Errno(EBADMSG)),
                Ok((count, _)) => bytes = &mut bytes[count..],
                Err(Errno(EAGAIN | EINTR)) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// One DNS frame in each direction, with a single deadline for connection,
/// writes and reads. The reply's two-byte length bounds the allocation.
fn tcp_reply(server: u32, packet: &[u8], deadline: i64) -> Result<Vec<u8>, Errno> {
    let sock = Socket(Sys::socket(
        AF_INET,
        SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC,
        i32::from(IPPROTO_TCP),
    )?);
    match Sys::connect(sock.0, &socket_address(server)) {
        Ok(_) => {}
        Err(Errno(EINPROGRESS | EINTR)) => {
            sock.wait(POLLOUT, deadline)?;
            let mut error = [0; 4];
            if Sys::getsockopt(sock.0, SOL_SOCKET, SO_ERROR, &mut error)? != 4 {
                return Err(Errno(EIO));
            }
            if i32::from_ne_bytes(error) != 0 {
                return Err(Errno(i32::from_ne_bytes(error)));
            }
        }
        Err(e) => return Err(e),
    }
    let length = u16::try_from(packet.len()).map_err(|_| Errno(EINVAL))?;
    let mut frame = Vec::with_capacity(packet.len() + 2);
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(packet);
    let mut remaining = frame.as_slice();
    while !remaining.is_empty() {
        sock.wait(POLLOUT, deadline)?;
        match Sys::sendto(sock.0, remaining, MSG_NOSIGNAL, None) {
            Ok(0) => return Err(Errno(EIO)),
            Ok(count) => remaining = &remaining[count..],
            Err(Errno(EAGAIN | EINTR)) => continue,
            Err(e) => return Err(e),
        }
    }
    let mut size = [0; 2];
    sock.receive(&mut size, deadline)?;
    let size = usize::from(u16::from_be_bytes(size));
    if size < 12 {
        return Err(Errno(EBADMSG));
    }
    frame.resize(size, 0);
    sock.receive(&mut frame, deadline)?;
    Ok(frame)
}

/// What one received datagram means for the question.
enum Verdict {
    /// Not an answer to this query: wait on.
    Discard,
    /// The records of the answer (an empty set is an answer too).
    Answer(Vec<DnsAnswer>),
    /// The server refuses or fails: ask the next one.
    Next,
}

/// Checks a datagram against the question (RFC 1035, 4.1.1; RFC 5452, 9.1):
/// the sender, the transaction number, the QR bit and the question.
fn judge(
    reply: &[u8],
    from: &[u8],
    servers: &[u32],
    id: u16,
    name: &str,
    q_type: u16,
) -> Result<Verdict, Errno> {
    if reply.len() < 12 || from.len() < size_of::<sockaddr_in>() {
        return Ok(Verdict::Discard);
    }
    let sender: &sockaddr_in = plain::from_bytes(&from[..size_of::<sockaddr_in>()]).unwrap();
    if sender.sin_port != htons(53) || !servers.contains(&sender.sin_addr.s_addr) {
        return Ok(Verdict::Discard);
    }
    if u16::from_be_bytes([reply[0], reply[1]]) != id || reply[2] & 0x80 == 0 {
        return Ok(Verdict::Discard);
    }
    if u16::from_be_bytes([reply[4], reply[5]]) != 1 {
        return Ok(Verdict::Discard);
    }
    let response = if reply[2] & 0x02 != 0 {
        Dns::parse_reply(reply, true)
    } else {
        Dns::parse(reply)
    }
    .map_err(|_| Errno(EBADMSG))?;
    let asked = response.queries.first();
    let same = asked.is_some_and(|question| {
        question.name.eq_ignore_ascii_case(name)
            && question.q_type == q_type
            && question.q_class == 1
    });
    if !same {
        return Ok(Verdict::Discard);
    }
    // The code of the answer: 0 gives the records, 3 (NXDOMAIN) ends the
    // lookup at once, anything else sends the query to the next server.
    Ok(match reply[3] & 0x0F {
        0 => Verdict::Answer(response.answers),
        3 => Verdict::Answer(Vec::new()),
        _ => Verdict::Next,
    })
}

/// Asks the servers of `resolv.conf` for the records of `q_type` of `name`:
/// `ATTEMPTS` rounds, in each the servers in turn, each with `SEND_TIMEOUT_MS`.
/// Errors: `ETIMEDOUT` when nobody answered, `EAGAIN` when servers failed or
/// refused, `EBADMSG` for a reply that does not parse, `ENOSYS` when the
/// process has no source of entropy for the transaction number.
fn query(name: &str, q_type: u16) -> Result<Vec<DnsAnswer>, Errno> {
    let name = name.trim_end_matches('.');
    // A label past 63 bytes would read as a pointer to the server, and the
    // builder of the packet cannot hold one past 255.
    if !valid_name(name) {
        return Err(Errno(EINVAL));
    }
    let servers: Vec<u32> = get_dns_servers()?
        .iter()
        .filter_map(|text| Ipv4Addr::from_str(text.trim()).ok())
        .map(|address| u32::from_ne_bytes(address.octets()))
        .collect();
    if servers.is_empty() {
        return Err(Errno(EIO));
    }

    // Without entropy the lookup fails (EAI_SYSTEM with ENOSYS for getaddrinfo).
    let id = transaction_id().ok_or(Errno(ENOSYS))?;
    let packet = Dns {
        transaction_id: id,
        flags: 0x0100,
        queries: vec![DnsQuery {
            name: name.to_string(),
            q_type,
            q_class: 0x0001,
        }],
        answers: vec![],
    }
    .compile();

    let sock = Socket(Sys::socket(
        AF_INET,
        SOCK_DGRAM | SOCK_CLOEXEC,
        i32::from(IPPROTO_UDP),
    )?);
    let mut buffer = vec![0u8; REPLY_SIZE];
    let mut failed = false;

    for _ in 0..ATTEMPTS {
        for &server in &servers {
            if Sys::sendto(sock.0, &packet, 0, Some(&socket_address(server))).is_err() {
                failed = true;
                continue;
            }
            let deadline = monotonic_ms() + SEND_TIMEOUT_MS;
            loop {
                let left = deadline - monotonic_ms();
                if left <= 0 {
                    break;
                }
                let mut wait = pollfd {
                    fd: sock.0,
                    events: POLLIN,
                    revents: 0,
                };
                // SAFETY: `wait` is one valid entry.
                let ready = unsafe { crate::header::poll::poll(&mut wait, 1, left as i32) };
                if ready < 0 {
                    if crate::platform::ERRNO.get() == EINTR {
                        continue;
                    }
                    failed = true;
                    break;
                }
                if ready == 0 {
                    break;
                }
                let mut from = [0u8; size_of::<sockaddr_in>()];
                let Ok((count, _)) = Sys::recvfrom(
                    sock.0,
                    Out::from_mut(buffer.as_mut_slice()),
                    0,
                    Some(&mut from),
                ) else {
                    failed = true;
                    break;
                };
                match judge(&buffer[..count], &from, &servers, id, name, q_type)? {
                    Verdict::Discard => {}
                    Verdict::Answer(records) => {
                        if buffer[2] & 0x02 != 0 {
                            // A delayed UDP answer can belong to an earlier
                            // server. Retry at the validated sender's address.
                            let sender: &sockaddr_in = plain::from_bytes(&from).unwrap();
                            let peer = sender.sin_addr.s_addr;
                            if let Ok(reply) = tcp_reply(peer, &packet, deadline)
                                && reply[2] & 0x02 == 0
                                && let Ok(Verdict::Answer(full)) =
                                    judge(&reply, &from, &[peer], id, name, q_type)
                            {
                                return Ok(full);
                            }
                            // An empty truncated answer (a server that limits the rate of its
                            // answers sends it) with no TCP answer is a failure of this server,
                            // as in musl: the next one is asked and the lookup ends in EAI_AGAIN.
                            if records.is_empty() {
                                failed = true;
                                break;
                            }
                        }
                        return Ok(records);
                    }
                    Verdict::Next => {
                        failed = true;
                        break;
                    }
                }
            }
        }
    }
    Err(Errno(if failed { EAGAIN } else { ETIMEDOUT }))
}

/// The IPv4 addresses `/etc/hosts` gives to `host`.
fn hosts_file(host: &str) -> Vec<in_addr> {
    use crate::{fs::File, header::fcntl, io::Read};
    let mut text = alloc::string::String::new();
    let Ok(mut file) = File::open(c"/etc/hosts".into(), fcntl::O_RDONLY) else {
        return Vec::new();
    };
    if file.read_to_string(&mut text).is_err() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut words = line.split_whitespace();
        let Some(address) = words.next().and_then(parse_ipv4_string) else {
            continue;
        };
        if words.any(|name| name.eq_ignore_ascii_case(host)) {
            found.push(in_addr { s_addr: address });
        }
    }
    found
}

pub fn lookup_host(host: &str) -> Result<LookupHost, Errno> {
    if let Some(host_direct_addr) = parse_ipv4_string(host) {
        // already an ip address
        return Ok(vec![in_addr {
            s_addr: host_direct_addr,
        }]);
    }

    // The hosts file answers before the name server is asked.
    let known = hosts_file(host);
    if !known.is_empty() {
        return Ok(known);
    }

    let answers = query(host, 0x0001)?;
    let addrs: Vec<_> = answers
        .into_iter()
        .filter_map(|answer| {
            if answer.a_type == 0x0001 && answer.a_class == 0x0001 && answer.data.len() == 4 {
                let addr = in_addr {
                    s_addr: u32::from_ne_bytes([
                        answer.data[0],
                        answer.data[1],
                        answer.data[2],
                        answer.data[3],
                    ]),
                };
                Some(addr)
            } else {
                None
            }
        })
        .collect();

    Ok(addrs)
}

/// The names `/etc/hosts` gives to the IPv4 address `addr`.
fn hosts_names(addr: &in_addr) -> Vec<Vec<u8>> {
    use crate::{fs::File, header::fcntl, io::Read};
    let mut text = alloc::string::String::new();
    let Ok(mut file) = File::open(c"/etc/hosts".into(), fcntl::O_RDONLY) else {
        return Vec::new();
    };
    if file.read_to_string(&mut text).is_err() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut words = line.split_whitespace();
        if words.next().and_then(parse_ipv4_string) == Some(addr.s_addr) {
            found.extend(words.map(|name| name.as_bytes().to_vec()));
        }
    }
    found
}

pub fn lookup_addr(addr: &in_addr) -> Result<Vec<Vec<u8>>, Errno> {
    // The hosts file answers before the name server is asked.
    let known = hosts_names(addr);
    if !known.is_empty() {
        return Ok(known);
    }
    let addr: [u8; 4] = addr.s_addr.to_ne_bytes();
    // Address intentionally backwards for reverse lookup
    let name = format!(
        "{}.{}.{}.{}.in-addr.arpa",
        addr[3], addr[2], addr[1], addr[0]
    );
    let names = query(&name, 0x000C)?
        .into_iter()
        .filter_map(|answer| {
            if answer.a_type == 0x000C && answer.a_class == 0x0001 {
                // answer.data is encoded kinda weird.
                // Basically length-prefixed strings for each
                // subsection of the domain.
                // We need to parse this to insert periods where
                // they belong (ie at the end of each string)
                Some(parse_revdns_answer(&answer.data))
            } else {
                None
            }
        })
        .collect();
    Ok(names)
}

fn parse_revdns_answer(data: &[u8]) -> Vec<u8> {
    if data.is_empty() || data[0] == 0 {
        return vec![0];
    }

    let mut cursor = 0;
    let mut index = 0;
    // First byte is a length; discard
    let mut output = data[1..].to_vec();
    let length = data.len() - 1;
    while index < length {
        let offset = data[index] as usize;
        // CVE-2024-21342
        if offset > length {
            return vec![0];
        }
        index = cursor + offset + 1;
        // A label that runs past the data (a missing terminator, or a length
        // byte that points beyond it) leaves no byte of the output to hold
        // its dot.
        if index > length {
            return vec![0];
        }
        // First byte was skipped so index is one less
        output[index - 1] = b'.';
        cursor = index;
    }
    // Response is NUL terminated so we must preserve that for C
    match output.last_mut() {
        Some(nul) => *nul = b'\0',
        // XXX: Likely unreachable
        None => {
            debug_assert!(output.is_empty());
            output = vec![0];
        }
    }
    output
}

/// The address of a dotted quad: four fields of one to three decimal digits,
/// each at most 255. Any other text (a name of four labels such as
/// `logs.eu-central-1.amazonaws.com` included) is `None`, so that it goes to
/// the name server.
pub fn parse_ipv4_string(ip_string: &str) -> Option<u32> {
    let mut octets = [0u8; 4];
    let mut fields = ip_string.trim().split('.');
    for octet in &mut octets {
        let field = fields.next()?;
        if field.is_empty() || field.len() > 3 || !field.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *octet = field.parse::<u8>().ok()?;
    }
    if fields.next().is_some() {
        return None;
    }
    Some(u32::from_ne_bytes(octets))
}

#[cfg(test)]
mod tests {
    use alloc::str;
    use core::ffi::CStr;

    use super::{parse_ipv4_string, parse_revdns_answer};

    #[test]
    fn a_name_of_four_labels_is_no_address() {
        assert_eq!(parse_ipv4_string("logs.eu-central-1.amazonaws.com"), None);
        assert_eq!(parse_ipv4_string("a.b.c.d"), None);
        assert_eq!(parse_ipv4_string("1.2.3.x"), None);
        assert_eq!(parse_ipv4_string("1.2.3.256"), None);
        assert_eq!(parse_ipv4_string("1.2.3"), None);
        assert_eq!(parse_ipv4_string("1.2.3.4.5"), None);
        assert_eq!(parse_ipv4_string("1..3.4"), None);
        assert_eq!(parse_ipv4_string("+1.2.3.4"), None);
        assert_eq!(
            parse_ipv4_string(" 10.1.2.3 "),
            Some(u32::from_ne_bytes([10, 1, 2, 3]))
        );
        assert_eq!(parse_ipv4_string("0.0.0.0"), Some(0));
        assert_eq!(
            parse_ipv4_string("255.255.255.255"),
            Some(u32::from_ne_bytes([255; 4]))
        );
    }

    // Actual response from a query
    const DNS_GOOGLE: &[u8] = &[3, 100, 110, 115, 6, 103, 111, 111, 103, 108, 101, 0];
    const EXPECTED_DNS_GOOGLE: &str = "dns.google\0";
    const EXPECTED_DNS_GOOGLE_RT: &str = "dns.google";

    // Fake response that has numbers within the name (e.g. like CDNs)
    const FAKE_WITH_NUMS: &[u8] = &[
        14, 102, 97, 107, 101, 45, 49, 48, 48, 45, 50, 45, 51, 45, 52, 8, 102, 111, 111, 98, 97,
        114, 50, 52, 4, 102, 97, 107, 101, 0,
    ];
    const EXPECTED_FAKE_RESPONSE: &str = "fake-100-2-3-4.foobar24.fake\0";
    const EXPECTED_FAKE_RESPONSE_RT: &str = "fake-100-2-3-4.foobar24.fake";

    const EMPTY_RESPONSE: &[u8] = &[0];
    const EXPECTED_EMPTY_RESPONSE: &str = "\0";
    const EXPECTED_EMPTY_RESPONSE_RT: &str = "";

    #[test]
    fn a_label_past_the_end_of_the_data_gives_the_empty_name() {
        // Found by fuzzing: the length byte 6 of the second label points past
        // the data, and the dot went to a byte the output does not have.
        assert_eq!(
            parse_revdns_answer(&[3, b'd', b'n', b's', 6, 0, 0, b'r']),
            [0]
        );
        // No terminating zero label.
        assert_eq!(parse_revdns_answer(&[3, b'd', b'n', b's']), [0]);
        assert_eq!(parse_revdns_answer(&[9, b'a']), [0]);
    }

    #[test]
    fn dns_response_dns_google() {
        let response = parse_revdns_answer(DNS_GOOGLE);
        assert_eq!(
            0,
            *response.last().unwrap(),
            "Response should end with a NUL byte"
        );

        let response_str = str::from_utf8(&response)
            .expect("Response is valid UTF-8; parsing shouldn't change that");
        assert_eq!(EXPECTED_DNS_GOOGLE, response_str);

        let response_cstr = CStr::from_bytes_with_nul(&response)
            .expect("Parsed response should have only one NUL byte");
        let response_cstr_str = response_cstr
            .to_str()
            .expect("Valid UTF-8 bytes to CStr to Rust str should be valid");
        assert_eq!(EXPECTED_DNS_GOOGLE_RT, response_cstr_str);
    }

    #[test]
    fn dns_response_fake_with_nums() {
        let response = parse_revdns_answer(FAKE_WITH_NUMS);
        assert_eq!(
            0,
            *response.last().unwrap(),
            "Response should end with a NUL byte"
        );

        let response_str = str::from_utf8(&response)
            .expect("Response is valid UTF-8; parsing shouldn't change that");
        assert_eq!(EXPECTED_FAKE_RESPONSE, response_str);

        let response_cstr = CStr::from_bytes_with_nul(&response)
            .expect("Parsed response should have only one NUL byte");
        let response_cstr_str = response_cstr
            .to_str()
            .expect("Valid UTF-8 bytes to CStr to Rust str should be valid");
        assert_eq!(EXPECTED_FAKE_RESPONSE_RT, response_cstr_str);
    }

    #[test]
    fn dns_response_empty() {
        let response = parse_revdns_answer(EMPTY_RESPONSE);
        assert_eq!(
            0,
            *response.last().unwrap(),
            "Response should end with a NUL byte"
        );

        let response_str = str::from_utf8(&response)
            .expect("Response is valid UTF-8; parsing shouldn't change that");
        assert_eq!(EXPECTED_EMPTY_RESPONSE, response_str);

        let response_cstr = CStr::from_bytes_with_nul(&response)
            .expect("Parsed response should have only one NUL byte");
        let response_cstr_str = response_cstr
            .to_str()
            .expect("Valid UTF-8 bytes to CStr to Rust str should be valid");
        assert_eq!(EXPECTED_EMPTY_RESPONSE_RT, response_cstr_str);
    }
}
