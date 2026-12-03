-- What each stage of a line gave, kept with the synthesis that was spoken from it, so a word said wrongly is
-- traced to the stage that said it (docs/store.md, `voice_syntheses`). Every column is null until its stage ran.
-- The words the conversion left are `left_words`: `left` alone is a word the database reserves.

ALTER TABLE public.voice_syntheses
    ADD COLUMN converted text,
    ADD COLUMN changed text,
    ADD COLUMN left_words text,
    ADD COLUMN corrected text,
    ADD COLUMN found text,
    ADD COLUMN spoken_from text;
