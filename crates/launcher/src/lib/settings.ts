/** The launcher settings as `get_settings` returns them; mirrors Rust's `LauncherSettings`. */
export interface LauncherSettings {
  scan_on_startup: boolean;
  minimize_to_tray: boolean;
  launch_on_startup: boolean;
  active_provider: string;
  gemini_model: string;
  save_chats: boolean;
  // Shown and switched only in the overlay; Save keeps the stored values.
  hints_first?: boolean;
  web_search?: boolean;
}

/**
 * What `available_providers` answers; mirrors Rust's `ProviderAvailability`, without
 * who can search the web: only the overlay reads that.
 */
export interface ProviderAvailability {
  gemini: boolean;
  claude: boolean;
  openai: boolean;
  /** False until the first CLI detection has ended: until then none is missing. */
  clis_checked: boolean;
  claude_where: string;
  openai_where: string;
  gemini_model: string;
  gemini_fallback_model: string;
  claude_model: string;
  openai_model: string;
}
