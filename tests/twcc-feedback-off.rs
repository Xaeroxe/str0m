use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use str0m::change::{SdpAnswer, SdpOffer};
use str0m::media::{Direction, MediaKind, Mid};
use str0m::rtp::RawPacket;
use str0m::rtp::rtcp::{Rtcp, Twcc};
use str0m::{Event, Rtc, RtcError};

mod common;
use common::{Peer, TestRtc, init_crypto_default, init_log, progress};

/// The receiver offers to receive video; the sender answers, without its transport-wide
/// feedback lines when `feedback` is false, as a peer that declines the feedback does.
fn offer_to_receive(
    r: &mut TestRtc,
    l: &mut TestRtc,
    direction: Direction,
    mid: Option<Mid>,
    feedback: bool,
) -> Mid {
    let mut change = r.sdp_api();
    let mid = match mid {
        Some(mid) => {
            change.set_direction(mid, direction);
            mid
        }
        None => change.add_media(MediaKind::Video, direction, None, None, None),
    };
    let (offer, pending) = change.apply().unwrap();
    let offer = SdpOffer::from_sdp_string(&offer.to_sdp_string()).unwrap();
    let answer = l.sdp_api().accept_offer(offer).unwrap().to_sdp_string();
    let answer: String = answer
        .split_inclusive("\r\n")
        .filter(|line| {
            feedback
                || !(line.starts_with("a=rtcp-fb:") && line.trim_end().ends_with(" transport-cc"))
        })
        .collect();
    let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
    r.sdp_api().accept_answer(pending, answer).unwrap();
    mid
}

fn send_for(l: &mut TestRtc, r: &mut TestRtc, mid: Mid, time: Duration) -> Result<(), RtcError> {
    let pt = l.params_vp8().pt();
    let until = l.duration() + time;
    while l.duration() < until {
        let wallclock = l.start + l.duration();
        let media_time = l.duration().into();
        if let Some(writer) = l.writer(mid) {
            writer.write(pt, wallclock, media_time, [1_u8; 80])?;
        }
        progress(l, r)?;
    }
    Ok(())
}

fn reports_sent(r: &TestRtc) -> Vec<&Twcc> {
    r.events
        .iter()
        .filter_map(|(_, e)| match e.as_raw_packet() {
            Some(RawPacket::RtcpTx(Rtcp::Twcc(twcc))) => Some(twcc),
            _ => None,
        })
        .collect()
}

/// The receiver's loss across the session's transport-wide numbering, in each of its stats
/// events since `from`: `None` while it has recorded no packet's number.
fn ingress_loss(r: &TestRtc, from: usize) -> Vec<Option<f32>> {
    r.events[from..]
        .iter()
        .filter_map(|(_, e)| match e {
            Event::PeerStats(stats) => Some(stats.ingress_loss_fraction),
            _ => None,
        })
        .collect()
}

/// The highest transport-wide sequence number the sender has put on a packet.
fn last_sent(l: &TestRtc) -> Option<u16> {
    l.events
        .iter()
        .filter_map(|(_, e)| match e.as_raw_packet() {
            Some(RawPacket::RtpTx(header, _)) => header.ext_vals.transport_cc,
            _ => None,
        })
        .max()
}

fn pair() -> Result<(TestRtc, TestRtc), RtcError> {
    init_log();
    init_crypto_default();
    let now = Instant::now();
    let mut l = TestRtc::new_with_rtc(
        Peer::Left.span(),
        Rtc::builder().enable_raw_packets(true).build(now),
    );
    let mut r = TestRtc::new_with_rtc(
        Peer::Right.span(),
        Rtc::builder()
            .enable_raw_packets(true)
            .set_stats_interval(Some(Duration::from_millis(500)))
            .build(now),
    );
    l.add_host_candidate((Ipv4Addr::new(1, 1, 1, 1), 1000).into());
    r.add_host_candidate((Ipv4Addr::new(2, 2, 2, 2), 2000).into());
    Ok((l, r))
}

fn connect(l: &mut TestRtc, r: &mut TestRtc) -> Result<(), RtcError> {
    while !(l.is_connected() && r.is_connected()) {
        progress(l, r)?;
    }
    let max = l.last.max(r.last);
    l.last = max;
    r.last = max;
    Ok(())
}

#[test]
fn without_feedback_no_packet_is_recorded_for_it() -> Result<(), RtcError> {
    let (mut l, mut r) = pair()?;
    let mid = offer_to_receive(&mut r, &mut l, Direction::RecvOnly, None, false);
    connect(&mut l, &mut r)?;
    send_for(&mut l, &mut r, mid, Duration::from_secs(3))?;

    // The sender numbered its packets for transport-wide feedback all the same.
    assert!(last_sent(&l).is_some_and(|seq| seq > 50));
    assert!(reports_sent(&r).is_empty());
    let loss = ingress_loss(&r, 0);
    assert!(!loss.is_empty());
    assert!(loss.iter().all(Option::is_none), "{loss:?}");
    Ok(())
}

#[test]
fn feedback_agreed_later_reports_from_the_first_packet_after() -> Result<(), RtcError> {
    let (mut l, mut r) = pair()?;
    let mid = offer_to_receive(&mut r, &mut l, Direction::RecvOnly, None, false);
    connect(&mut l, &mut r)?;
    send_for(&mut l, &mut r, mid, Duration::from_secs(2))?;
    let before = last_sent(&l).unwrap();
    assert!(reports_sent(&r).is_empty());

    offer_to_receive(&mut r, &mut l, Direction::Inactive, Some(mid), true);
    offer_to_receive(&mut r, &mut l, Direction::RecvOnly, Some(mid), true);
    let from = r.events.len();
    send_for(&mut l, &mut r, mid, Duration::from_secs(2))?;

    let reports = reports_sent(&r);
    assert!(!reports.is_empty());
    assert!(
        reports[0].base_seq > before,
        "the first report starts at {}, after {before}",
        reports[0].base_seq
    );
    assert!(ingress_loss(&r, from).iter().any(Option::is_some));
    Ok(())
}
