const error = await window.__TAURI__.core.invoke("startup_error");
document.querySelector("#error").textContent = error;
