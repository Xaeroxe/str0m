//! Tests for moving an existing media into another MediaStream with `SdpApi::set_stream_id`.

use std::net::Ipv4Addr;

use str0m::RtcError;
use str0m::media::{Direction, MediaKind};

mod common;
use common::{Peer, TestRtc, init_crypto_default, init_log, negotiate};

/// The next offer declares the media with the new stream id, keeping its track id and m-line, and
/// the answerer sees the media in that stream.
#[test]
fn set_stream_id_moves_media_into_another_stream() -> Result<(), RtcError> {
    init_log();
    init_crypto_default();

    let mut l = TestRtc::new(Peer::Left);
    let mut r = TestRtc::new(Peer::Right);
    l.add_host_candidate((Ipv4Addr::new(1, 1, 1, 1), 1000).into());
    r.add_host_candidate((Ipv4Addr::new(2, 2, 2, 2), 2000).into());

    let mid = negotiate(&mut l, &mut r, |change| {
        change.add_media(
            MediaKind::Audio,
            Direction::SendOnly,
            Some("first".into()),
            Some("track".into()),
            None,
        )
    });
    assert_eq!(r.media(mid).unwrap().stream_id(), "first");

    let mut change = l.rtc.sdp_api();
    change.set_stream_id(mid, "second");
    let (offer, pending) = change
        .apply()
        .expect("a stream id change needs a negotiation");
    let sdp = offer.to_sdp_string();
    assert!(sdp.contains("a=msid:second track"), "{sdp}");
    assert_eq!(sdp.matches("m=audio").count(), 1, "no new m-line: {sdp}");

    let answer = r.rtc.sdp_api().accept_offer(offer)?;
    l.rtc.sdp_api().accept_answer(pending, answer)?;
    assert_eq!(r.media(mid).unwrap().stream_id(), "second");
    assert_eq!(l.media(mid).unwrap().stream_id(), "second");
    assert_eq!(l.media(mid).unwrap().track_id(), "track");
    Ok(())
}

/// Setting the stream id a media already has, or one of a media that does not exist, changes
/// nothing and needs no negotiation.
#[test]
fn set_stream_id_unchanged_needs_no_negotiation() -> Result<(), RtcError> {
    init_log();
    init_crypto_default();

    let mut l = TestRtc::new(Peer::Left);
    let mut r = TestRtc::new(Peer::Right);
    l.add_host_candidate((Ipv4Addr::new(1, 1, 1, 1), 1000).into());
    r.add_host_candidate((Ipv4Addr::new(2, 2, 2, 2), 2000).into());

    let mid = negotiate(&mut l, &mut r, |change| {
        change.add_media(
            MediaKind::Video,
            Direction::SendOnly,
            Some("same".into()),
            None,
            None,
        )
    });

    let mut change = l.rtc.sdp_api();
    change.set_stream_id(mid, "same");
    change.set_stream_id("nonexistent".into(), "other");
    assert!(!change.has_changes());
    assert!(change.apply().is_none());
    Ok(())
}
