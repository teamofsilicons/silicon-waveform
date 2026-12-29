-- Waveform's default voice becomes a man's, medium-deep: Algieba (Google: "Smooth").
UPDATE waveform_provider_defaults SET voice_profile = 'algieba' WHERE voice_profile = 'kore';

-- Until now the default was copied into every account's settings on first use, so a saved 'kore' doesn't say whether
-- anybody chose it. These accounts follow the default again. Whoever wants Kore chooses it once more.
UPDATE waveform_account_preferences SET voice_profile = NULL WHERE voice_profile = 'kore';

-- The same kind of voice when OpenAI speaks instead. ElevenLabs' voice for this profile, Darian, already is one.
UPDATE waveform_voice_profiles SET profile = jsonb_set(profile, '{openai_voice}', '"onyx"')
WHERE id = 'algieba' AND profile->>'openai_voice' = 'fable';
