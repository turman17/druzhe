// Shared by ats/ and ats-v2/. Finds elements by role and form semantics only, so the
// variant can rename ids and classes freely.
(function () {
  const form = document.querySelector('form');

  // Location combobox: a text input with role=combobox filtering an aria-controls listbox.
  // The value only counts once an option is picked; it lands in the hidden input.
  const combo = form.querySelector('[role=combobox]');
  const list = document.getElementById(combo.getAttribute('aria-controls'));
  const hidden = form.querySelector('input[type=hidden][name=location]');
  const options = Array.from(list.querySelectorAll('[role=option]'));
  const open = (yes) => { list.hidden = !yes; combo.setAttribute('aria-expanded', String(yes)); };
  combo.addEventListener('input', () => {
    hidden.value = '';
    const q = combo.value.trim().toLowerCase();
    let any = false;
    options.forEach((o) => { const hit = q && o.textContent.toLowerCase().includes(q); o.hidden = !hit; any ||= hit; });
    open(any);
  });
  combo.addEventListener('blur', () => setTimeout(() => open(false), 150));
  options.forEach((o) => o.addEventListener('mousedown', (e) => {
    e.preventDefault();
    combo.value = hidden.value = o.textContent;
    combo.setCustomValidity('');
    open(false);
  }));

  const file = form.querySelector('input[type=file]');
  const fileName = document.getElementById(file.getAttribute('aria-describedby'));
  file.addEventListener('change', () => { fileName.textContent = file.files[0] ? file.files[0].name : 'No file chosen'; });

  form.addEventListener('submit', (e) => {
    e.preventDefault();
    combo.setCustomValidity(hidden.value ? '' : 'Pick a location from the list');
    const errors = document.querySelector('[role=alert]');
    if (!form.checkValidity()) {
      const bad = Array.from(form.elements).filter((el) => el.willValidate && !el.validity.valid);
      errors.textContent = 'Please fix: ' + bad.map((el) => el.name || el.id).filter((n, i, a) => a.indexOf(n) === i).join(', ');
      bad[0].focus();
      return;
    }
    const data = {};
    for (const [k, v] of new FormData(form)) data[k] = v instanceof File ? v.name : v;
    sessionStorage.setItem('application', JSON.stringify(data));
    location.href = '../ats/confirmation.html';
  });
})();
