-- Once, when the release with the backend addresses goes live and backend.accounts.teamofsilicons.com answers.
--
-- Waveform keeps the link of each account's profile photo as Silicon Accounts gave it. Photos people uploaded move from
-- accounts.teamofsilicons.com/v1/photos/ to backend.accounts.teamofsilicons.com/v1/photos/. Silicon Accounts sends a new
-- link only when somebody changes their profile, so the saved ones are rewritten here. Photos on iris.teamofsilicons.com
-- stay as they are. Running it again changes nothing.
UPDATE waveform_accounts
SET pfp_url = 'https://backend.accounts.teamofsilicons.com' || substr(pfp_url, length('https://accounts.teamofsilicons.com') + 1),
    updated_at = now()
WHERE starts_with(pfp_url, 'https://accounts.teamofsilicons.com/v1/photos/');
