import "./style.css";

// Минимальный фронт-обёртка над CDK (команды Tauri подключаются позже).
const vkStatus = document.querySelector<HTMLParagraphElement>("#vk-status");
const ymStatus = document.querySelector<HTMLParagraphElement>("#ym-status");
const syncButton = document.querySelector<HTMLButtonElement>("#sync-start");

function refreshSyncAvailability() {
  const vkOk = vkStatus?.textContent?.includes("авторизован") && !vkStatus.textContent.includes("не ");
  const ymOk = ymStatus?.textContent?.includes("авторизован") && !ymStatus.textContent.includes("не ");
  if (syncButton) syncButton.disabled = !(vkOk && ymOk);
}

document.querySelector("#vk-login")?.addEventListener("click", () => {
  if (vkStatus) vkStatus.textContent = "Статус: вход через WebView (скоро)";
});

document.querySelector("#ym-login")?.addEventListener("click", () => {
  if (ymStatus) ymStatus.textContent = "Статус: вход через WebView (скоро)";
});

refreshSyncAvailability();
