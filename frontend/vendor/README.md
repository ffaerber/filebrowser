Third-party libraries, vendored so the frontend needs no build step.

| File | Package | Version | License |
|---|---|---|---|
| `marked.umd.js` | [marked](https://github.com/markedjs/marked) (`lib/marked.umd.js`) | 18.4.2 | MIT |
| `purify.min.js` | [DOMPurify](https://github.com/cure53/DOMPurify) (`dist/purify.min.js`) | 3.5.1 | MPL-2.0 or Apache-2.0 |

To update, run `npm pack <package>@<version>`, copy the same files, and
change the versions here and in `app.js`.
