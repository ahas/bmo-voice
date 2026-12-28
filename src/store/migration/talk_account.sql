-- The account whose live talk a briefing was said in; none where it was said in no talk.
ALTER TABLE "voice_briefings" ADD COLUMN "talk_account" bigint;
