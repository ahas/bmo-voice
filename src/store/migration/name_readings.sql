-- How a name is said, one row for each spelling and language. The two columns of `voice_names` are copied as they
-- stand, an empty one saying the spelling stays as written; that table is left for an earlier release and read no more.

CREATE TABLE public.voice_name_readings (
    written public.citext NOT NULL,
    language text NOT NULL,
    said text NOT NULL,
    set_at bigint NOT NULL
);

ALTER TABLE ONLY public.voice_name_readings
    ADD CONSTRAINT voice_name_readings_pkey PRIMARY KEY (written, language);

INSERT INTO public.voice_name_readings (written, language, said, set_at)
SELECT written, 'ko', ko, set_at FROM public.voice_names
UNION ALL
SELECT written, 'en', en, set_at FROM public.voice_names;

-- A seed name the owner removed stays as written, though a pack still names it.
INSERT INTO public.voice_name_readings (written, language, said, set_at)
SELECT seed.written, column_of.language, '', EXTRACT(EPOCH FROM now())::bigint
FROM public.voice_name_seeds AS seed
CROSS JOIN unnest(ARRAY['ko', 'en']) AS column_of (language)
WHERE NOT EXISTS (SELECT 1 FROM public.voice_names AS name WHERE name.written = seed.written);
