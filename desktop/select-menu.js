(function () {
  'use strict';

  var CHECK = '<svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>';
  var open = null;

  function isTarget(el) {
    return el && el.tagName === 'SELECT' && !el.multiple && !el.disabled && !el.closest('#gdv-engine');
  }

  function close(refocus) {
    if (!open) return;
    var s = open.select;
    open.menu.remove();
    s.removeAttribute('aria-expanded');
    open = null;
    if (refocus && document.contains(s)) s.focus();
  }

  function pick(select, index) {
    if (select.selectedIndex !== index) {
      select.selectedIndex = index;
      select.dispatchEvent(new Event('input', { bubbles: true }));
      select.dispatchEvent(new Event('change', { bubbles: true }));
    }
    close(true);
  }

  function place(select, menu) {
    var r = select.getBoundingClientRect();
    menu.style.minWidth = r.width + 'px';
    var h = menu.offsetHeight;
    var below = window.innerHeight - r.bottom - 8;
    var top = (h > below && r.top - 8 > below) ? r.top - h - 4 : r.bottom + 4;
    var left = Math.min(r.left, window.innerWidth - menu.offsetWidth - 8);
    menu.style.top = Math.max(8, top) + 'px';
    menu.style.left = Math.max(8, left) + 'px';
  }

  function show(select) {
    close(false);
    var menu = document.createElement('div');
    menu.className = 'select-menu';
    menu.setAttribute('role', 'listbox');
    if (select.getAttribute('aria-label')) menu.setAttribute('aria-label', select.getAttribute('aria-label'));
    var current = null;
    Array.prototype.forEach.call(select.children, function (node) {
      var opts = node.tagName === 'OPTGROUP' ? node.children : [node];
      if (node.tagName === 'OPTGROUP') {
        var label = document.createElement('div');
        label.className = 'select-menu-group';
        label.textContent = node.label;
        menu.appendChild(label);
      }
      Array.prototype.forEach.call(opts, function (o) {
        if (o.tagName !== 'OPTION' || o.hidden) return;
        var b = document.createElement('button');
        b.type = 'button';
        b.className = 'select-menu-option';
        b.setAttribute('role', 'option');
        b.setAttribute('aria-selected', o.selected ? 'true' : 'false');
        b.disabled = o.disabled || (node.tagName === 'OPTGROUP' && node.disabled);
        b.innerHTML = '<span></span>' + (o.selected ? CHECK : '');
        b.firstChild.textContent = o.textContent;
        b.addEventListener('click', function () { pick(select, o.index); });
        if (o.selected) current = b;
        menu.appendChild(b);
      });
    });
    (select.closest('dialog[open]') || document.body).appendChild(menu);
    select.setAttribute('aria-expanded', 'true');
    open = { select: select, menu: menu };
    place(select, menu);
    var first = current || menu.querySelector('.select-menu-option:not(:disabled)');
    if (first) { first.focus(); first.scrollIntoView({ block: 'nearest' }); }
  }

  function move(step) {
    var items = Array.prototype.filter.call(open.menu.querySelectorAll('.select-menu-option'), function (b) { return !b.disabled; });
    if (!items.length) return;
    var i = items.indexOf(document.activeElement);
    i = i < 0 ? 0 : Math.max(0, Math.min(items.length - 1, i + step));
    items[i].focus();
  }

  document.addEventListener('mousedown', function (e) {
    if (open && open.menu.contains(e.target)) return;
    var t = e.target;
    if (isTarget(t) && e.button === 0) {
      e.preventDefault();
      if (open && open.select === t) { close(true); return; }
      t.focus();
      show(t);
      return;
    }
    close(false);
  }, true);

  document.addEventListener('keydown', function (e) {
    if (open && open.menu.contains(document.activeElement)) {
      if (e.key === 'ArrowDown') { e.preventDefault(); move(1); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); move(-1); }
      else if (e.key === 'Home') { e.preventDefault(); move(-1e6); }
      else if (e.key === 'End') { e.preventDefault(); move(1e6); }
      else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); close(true); }
      else if (e.key === 'Tab') { close(true); }
      return;
    }
    var t = e.target;
    if (isTarget(t) && (e.key === 'Enter' || e.key === ' ' || e.key === 'F4' || (e.altKey && (e.key === 'ArrowDown' || e.key === 'ArrowUp')))) {
      e.preventDefault();
      show(t);
    }
  }, true);

  window.addEventListener('resize', function () { close(false); });
  document.addEventListener('scroll', function (e) { if (open && !open.menu.contains(e.target)) close(false); }, true);
  window.addEventListener('blur', function () { close(false); });
  new MutationObserver(function () { if (open && !document.contains(open.select)) close(false); })
    .observe(document.body, { childList: true, subtree: true });
})();
