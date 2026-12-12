// A static server for ../ui, so the screens load the way Tauri serves them (same-origin scripts).
const http = require("node:http");
const fs = require("node:fs");
const path = require("node:path");

const root = path.resolve(__dirname, "..", "ui");
const types = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".css": "text/css",
  ".woff2": "font/woff2",
  ".txt": "text/plain",
};

function serve(port) {
  return http.createServer((request, response) => {
    const name = request.url === "/" ? "index.html" : decodeURIComponent(request.url.split("?")[0]).slice(1);
    const file = path.join(root, path.normalize(name));
    if (!file.startsWith(root) || !fs.existsSync(file)) {
      response.writeHead(404);
      return response.end();
    }
    response.writeHead(200, { "Content-Type": types[path.extname(file)] || "application/octet-stream", Connection: "close" });
    fs.createReadStream(file).pipe(response);
  }).listen(port);
}

if (require.main === module) {
  serve(Number(process.env.PORT) || 4173);
}

module.exports = { serve };
