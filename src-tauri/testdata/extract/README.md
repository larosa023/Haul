Test archives for the extractor (`src/extract/tests.rs`).

- `multi.part*.rar`, `pass5.rar`, `hp5.rar`, `comment.rar`, `solid.rar`: made with RAR 7 (in a UTF-8 locale) from a
  small folder (`Game/`), see the tests for what's inside.
- `rar4-crypted.rar`, `hpw-comment.rar`, `unicode5.rar`: from the `unrar` crate's test data
  (https://github.com/muja/unrar.rs, MIT or Apache-2.0).
- zipcrypto.zip: made here with Info-ZIP `zip -r -P 'pässwörd'` (old ZipCrypto encryption): s/one.txt = "top secret", s/two.bin = 100000 bytes, byte i = (i*9+3)%251.
