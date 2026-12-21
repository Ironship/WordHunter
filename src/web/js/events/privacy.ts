// First-run network/privacy choice and offline preset (D4).
// Keeps existing preference defaults intact for compatibility while asking
// every profile once whether online features may be used.
import { state, saveState } from "../state.js";
import { applyPreferences, syncSettingsControls } from "../preferences.js";
import { showToast } from "../toast.js";
import { t } from "../i18n.js";

export function updatePrivacyBanner(): void {
  const banner = document.querySelector<HTMLElement>("[data-privacy-banner]");
  if (!banner) return;
  banner.hidden = state.preferences?.privacyChoiceMade === true;
}

function applyOfflinePreset(): void {
  state.preferences.autoTranslateWords = false;
  state.preferences.useEdgeTts = false;
  state.preferences.autoTtsOnWordFocus = false;
  state.preferences.autoTtsOnFlashcardOpen = false;
  state.preferences.disableUpdateCheck = true;
  state.preferences.privacyChoiceMade = true;
  void saveState();
  void applyPreferences();
  syncSettingsControls();
  updatePrivacyBanner();
  showToast(t("toast.privacyOfflineApplied"));
}

function confirmOnlineFeatures(): void {
  state.preferences.privacyChoiceMade = true;
  void saveState();
  updatePrivacyBanner();
  showToast(t("toast.privacyOnlineConfirmed"));
}

export function bindPrivacyEvents(): void {
  document.addEventListener("click", (event) => {
    const target = event.target instanceof Element
      ? event.target.closest<HTMLElement>("[data-privacy-action]")
      : null;
    if (!target) return;
    const action = target.dataset.privacyAction;
    if (action === "offline") {
      applyOfflinePreset();
    } else if (action === "online") {
      confirmOnlineFeatures();
    } else if (action === "settings") {
      state.preferences.privacyChoiceMade = true;
      void saveState();
      updatePrivacyBanner();
      document.querySelector<HTMLElement>('.nav-item[data-view="settings"]')?.click();
    }
  });
  window.addEventListener("wordhunter:state-replaced", updatePrivacyBanner);
  updatePrivacyBanner();
}
