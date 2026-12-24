"use strict";

// The usual FiveM page pattern: listen for SendNUIMessage, post callbacks with fetch().
window.addEventListener("message", function (event) {
  const data = event.data || {};
  if (data.type === "panel") {
    document.getElementById("panel").classList.toggle("hidden", !data.visible);
    document.getElementById("points").textContent = String(data.points || 0);
  } else if (data.type === "points") {
    document.getElementById("points").textContent = String(data.points || 0);
  }
});

document.getElementById("close").addEventListener("click", function () {
  fetch("https://" + GetParentResourceName() + "/close", {
    method: "POST",
    headers: { "Content-Type": "application/json; charset=UTF-8" },
    body: JSON.stringify({}),
  });
});
