ALTER TABLE voices
  ADD COLUMN owner bigint,
  ADD COLUMN item text,
  ADD COLUMN title text,
  ADD COLUMN source text,
  ADD COLUMN license text,
  ADD COLUMN license_url text,
  ADD COLUMN state text DEFAULT 'ready' NOT NULL,
  ADD COLUMN failure text,
  ADD COLUMN request text,
  ADD COLUMN files text;

CREATE INDEX voices_owner ON voices (owner) WHERE owner IS NOT NULL;
