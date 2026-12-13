(() => {
  let shown = false;

  // Keep profiles reachable when Exchange cannot start.
  function showUnavailableExchange() {
    if (shown) return;
    shown = true;

    const style = document.createElement('style');
    style.textContent = `
      html, body {
        margin: 0;
        padding: 0;
        min-height: 100%;
        background: #1b1f23;
      }

      #qs-exchange-unavailable,
      #qs-exchange-unavailable * {
        box-sizing: border-box;
        margin: 0;
        padding: 0;
        border: 0;
      }

      #qs-exchange-unavailable {
        min-height: 100vh;
        min-height: 100dvh;
        width: 100%;
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 32px 24px;
        background: radial-gradient(ellipse 68% 58% at 50% 38%, rgba(102, 246, 255, 0.055) 0%, rgba(102, 246, 255, 0) 68%), #1b1f23;
        color: #f8f9fa;
        font: 400 14.5px/1.6 "Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;
        -webkit-font-smoothing: antialiased;
      }

      #qs-exchange-unavailable section {
        width: 100%;
        max-width: 460px;
        text-align: left;
      }

      #qs-exchange-unavailable .status-accent {
        width: 28px;
        height: 3px;
        margin-bottom: 20px;
        border-radius: 999px;
        background: #ffc107;
      }

      #qs-exchange-unavailable h1 {
        font-size: 26px;
        font-weight: 600;
        line-height: 1.25;
        letter-spacing: -0.025em;
        color: #f8f9fa;
      }

      #qs-exchange-unavailable p {
        margin: 12px 0 0;
        font-size: 14.5px;
        line-height: 1.6;
        color: #adb5bd;
      }

      #qs-exchange-unavailable .wallet-note {
        border-top: 1px solid rgba(255, 255, 255, 0.08);
        margin: 24px 0 0;
        padding-top: 20px;
        font-size: 13.5px;
        line-height: 1.6;
        color: #8c97a2;
      }

      #qs-exchange-unavailable button {
        margin-top: 24px;
        height: 42px;
        padding: 0 22px;
        border-radius: 8px;
        background: linear-gradient(180deg, #52e8f2 0%, #3ad8e5 100%);
        color: #0b1318;
        font: inherit;
        font-size: 13.5px;
        font-weight: 600;
        text-align: center;
        cursor: pointer;
      }

      @media (max-width: 480px) {
        #qs-exchange-unavailable button { width: 100%; }
      }

      #qs-exchange-unavailable button:hover { background: #66f6ff; }
      #qs-exchange-unavailable button:focus-visible {
        outline: none;
        box-shadow: 0 0 0 2px #1b1f23, 0 0 0 4px #66f6ff;
      }

      #qs-exchange-unavailable [role="status"] {
        margin: 12px 0 0;
        font-size: 12.5px;
        line-height: 1.45;
        color: #ff7b7b;
        overflow-wrap: anywhere;
      }

      #qs-exchange-unavailable [role="status"]:empty { margin-top: 0; }
    `;
    // A slow WebView can finish loading before Vue mounts. Leave its root in place
    // so mounting replaces the offline screen and its styles.
    const root = document.getElementById('app') || document.body;
    root.innerHTML = `
      <main id="qs-exchange-unavailable">
        <section>
          <div class="status-accent" aria-hidden="true"></div>
          <h1>QubicSwap Exchange is unavailable</h1>
          <p>The Exchange may be down, or your internet connection may be offline. Quit and reopen QubicSwap to try again.</p>
          <p class="wallet-note">Your profiles are available offline. You can still manage your profiles and backups.</p>
          <button type="button">Open profiles</button>
          <p role="status"></p>
        </section>
      </main>
    `;

    root.prepend(style);
    const screen = root.querySelector('#qs-exchange-unavailable');
    screen.querySelector('button').addEventListener('click', async () => {
      try {
        await window.__TAURI_INTERNALS__.invoke('wallet_open', { page: 'settings' });
      } catch (error) {
        screen.querySelector('[role="status"]').textContent = String(error);
      }
    });
  }

  window.addEventListener('qubicswap-exchange-startup-failed', showUnavailableExchange, { once: true });
  window.addEventListener('load', () => {
    if (!document.querySelector('#app[data-v-app]')) showUnavailableExchange();
  }, { once: true });
})();
