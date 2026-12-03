# Fixtures

Static sites in `sites/`, served by `scripts/e2e.sh` at `$FIXTURE_BASE_URL/<site>/` (python3 http.server, random port).

- `ats/` - Greenhouse-like application: text fields, location combobox (pick from list), resume upload, LinkedIn, two custom questions, visa radios, EEO selects. Submit goes to `ats/confirmation.html` (shows the submitted JSON) only when required fields are valid; otherwise `[role=alert]` lists them. Used by form-fill/act live tests and flow record/replay.
- `ats-v2/` - same form with new ids/classes, reordered fields and reworded labels; field `name`s are unchanged. Used by heal tests: a flow recorded on `ats/` must heal and submit here.
- `editor/` - Medium-like draft: title, contenteditable body, Publish -> modal with topic chips and `Publish now` (irreversible), then `published.html` with the post URL. Used by guard (confirm before irreversible) and rich-text input tests.
- `captcha/` - "Verify you are human" page with a `.g-recaptcha` div and an iframe at `recaptcha/api2/anchor.html`. Used by captcha-handover tests.
- `covered/` - `#continue` button covered by a fixed cookie banner until "Accept all"/"Reject" is clicked. Used by covered-click / overlay tests.
- `cabins/` - Larchwick, an invented cabin-booking site for the demo video: search (region, weekend, guests), results with price and lake-view filters, listing with gallery, guest form, "Confirm and pay" (`fetch` POST `cabins/book`, JSON) and `confirmed.html`. Photos are SVG drawn in `site.js`; fonts are OFL. Only Alder Point Cabin is lakeside, sleeps 2 and is under $200. Used by `hold_chrome` and the `cabin-book` bench task.

`files/resume.pdf` is the upload for `ats*`. Keep pages dependency-free and offline.
