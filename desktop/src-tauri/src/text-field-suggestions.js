(() => {
  const fields = 'input:not([type]), input:is([type="text"], [type="search"], [type="tel"], [type="email"], [type="url"], [type="number"]), textarea';

  function disableSuggestions(field) {
    field.setAttribute('autocomplete', 'off');
    field.setAttribute('autocorrect', 'off');
    field.setAttribute('spellcheck', 'false');
    field.setAttribute('writingsuggestions', 'false');
  }

  document.querySelectorAll(fields).forEach(disableSuggestions);

  // Searches and dialogs can add fields after the page has loaded.
  new MutationObserver((records) => {
    for (const { addedNodes } of records) {
      for (const node of addedNodes) {
        if (!(node instanceof Element)) continue;
        if (node.matches(fields)) disableSuggestions(node);
        node.querySelectorAll(fields).forEach(disableSuggestions);
      }
    }
  }).observe(document, { childList: true, subtree: true });
})();
