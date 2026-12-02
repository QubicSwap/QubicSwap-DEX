(() => {
  const editable = 'input:not([type]), input:is([type="text"], [type="password"], [type="search"], [type="tel"], [type="email"], [type="url"], [type="number"]), textarea, [contenteditable="true"], [contenteditable=""]';

  // Hide browser page context menus while keeping Cut/Copy/Paste on text inputs and selected text.
  window.addEventListener('contextmenu', (event) => {
    const target = event.target instanceof Element ? event.target : event.target?.parentElement;
    if (target?.closest(editable)) return;
    const selection = window.getSelection();
    if (selection && !selection.isCollapsed && selection.toString() && event.target instanceof Node && selection.containsNode(event.target, true)) {
      return;
    }
    event.preventDefault();
  });
})();
