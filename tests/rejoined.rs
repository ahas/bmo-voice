//! A line's sound made again (`docs/boundary-api.md`, 「The speech API」): an Ogg stream that differs in its serial
//! number alone goes on from wherever the first broke off, byte for byte, and another sound does not.

use bmo_voice::speech::rejoined::{Differs, Rejoined};

// Three pages of made-up sound, the last packet running over a page's end.
fn stream(serial: u32, fill: u8) -> Vec<u8> {
  let mut bytes = Vec::new();
  let mut writer = ogg::PacketWriter::new(&mut bytes);
  let packets = [
    (vec![1; 19], ogg::PacketWriteEndInfo::EndPage),
    (vec![fill; 300], ogg::PacketWriteEndInfo::EndPage),
    (vec![3; 70_000], ogg::PacketWriteEndInfo::EndStream),
  ];

  for (position, (packet, end)) in (0_u64..).zip(packets) {
    writer.write_packet(packet, serial, end, position).expect("it is written");
  }

  drop(writer);
  bytes
}

fn broken_off_at(first: &[u8], at: usize) -> Rejoined {
  let mut sound = Rejoined::default();

  assert_eq!(sound.take(&first[..at]).expect("the first sound"), &first[..at]);
  sound.restart();
  sound
}

#[test]
fn a_stream_made_again_goes_on_from_where_the_first_broke_off() {
  let first = stream(7, 2);
  let again = stream(0x5eed_0001, 2);

  // Before, inside and after the capture pattern, serial number, checksum, a page's body and a page's end.
  for at in [0, 2, 14, 16, 20, 24, 27, 40, 47, 48, 200, 5_000, first.len() - 1, first.len()] {
    // The serial number is the first stream's as far as it was heard, and the second's from there on.
    let mut serial = 0x5eed_0001_u32.to_le_bytes();

    for (byte, place) in serial.iter_mut().zip(14..at) {
      *byte = first[place];
    }

    let expected = stream(u32::from_le_bytes(serial), 2);

    for piece in [1, 4_096] {
      let mut sound = broken_off_at(&first, at);
      let mut heard = first[..at].to_vec();

      for bytes in again.chunks(piece) {
        heard.extend(sound.take(bytes).unwrap_or_else(|why| panic!("cut at {at}: {why}")));
      }

      assert_eq!(sound.end(), Ok(()), "cut at {at}");
      assert!(heard == expected, "cut at {at} in pieces of {piece}");
    }
  }
}

#[test]
fn another_sound_or_one_that_ends_short_does_not_go_on() {
  let first = stream(7, 2);

  assert_eq!(broken_off_at(&first, 200).take(&stream(8, 4)), Err(Differs::Sound));

  let mut sound = broken_off_at(&first, 5_000);

  assert_eq!(sound.take(&stream(8, 2)[..47]), Ok(Vec::new()));
  assert_eq!(sound.end(), Err(Differs::Short));

  let mut bare = broken_off_at(&[1, 0, 2, 0], 4);

  assert_eq!(bare.take(&[1, 0, 9, 0]), Err(Differs::Sound));
  // Nothing that follows a difference is taken, however well it matches.
  assert_eq!(bare.take(&[1, 0, 2, 0, 5]), Err(Differs::Sound));
}
