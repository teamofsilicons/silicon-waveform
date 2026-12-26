/**
 * Every teamofsilicons.com address this site uses. The name says what is behind it: `backend.<app>` is an app's backend,
 * `<app>` alone is pages that a person opens. Nothing else in the site spells one out.
 *
 * Those with a setting named beside them are defaults: lib/server/env.ts reads the setting at run time, so one build
 * serves any company.
 */
export const ENDPOINTS = {
  /** This app's backend (SILICON_WAVEFORM_BACKEND_URL). */
  appBackend: "https://backend.waveform.teamofsilicons.com",
  /** This site (SILICON_WAVEFORM_URL). */
  appPages: "https://waveform.teamofsilicons.com",
  /** Silicon Accounts' backend (SILICON_ACCOUNTS_BACKEND_URL). */
  accountsBackend: "https://backend.accounts.teamofsilicons.com",
  /** The public Silicon Accounts' pages: its hosted sign-in, and the issuer of its tokens. */
  accountsPages: "https://accounts.teamofsilicons.com",
  /** Where profile photos live (SILICON_IRIS_URL). */
  iris: "https://iris.teamofsilicons.com",
  /** Links a person opens. */
  docs: "https://docs.waveform.teamofsilicons.com",
  store: "https://apps.teamofsilicons.com/apps/waveform",
} as const;
