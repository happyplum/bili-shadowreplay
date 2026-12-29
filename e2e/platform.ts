import { once } from "node:events";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { Submission } from "./submission";

/** The test build directs account lookup, video upload and submission here. */
export async function startPlatform(media: string) {
  const submission = new Submission(media);
  const cover = readFileSync("src-tauri/crates/ffmpeg_utils/src/image/fixtures/still.jpg");
  const server = createServer(async (req, res) => {
    const { pathname, searchParams } = new URL(req.url!, origin);
    function json(data: unknown) {
      res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify(data));
    }
    switch (pathname) {
      case "/x/web-interface/nav":
        return json({
          code: 0,
          data: {
            wbi_img: {
              img_url: `${origin}/wbi/${"a".repeat(32)}.png`,
              sub_url: `${origin}/wbi/${"b".repeat(32)}.png`,
            },
          },
        });
      case "/x/space/wbi/acc/info":
        return json(searchParams.get("mid") === "12345"
          ? { code: 0, data: { mid: 12345, name: "E2E", face: `${origin}/cover.jpg` } }
          : { code: -404 });
      case "/cover.jpg":
        res.writeHead(200, { "Content-Type": "image/jpeg" }).end(cover);
        return;
    }
    if (!(await submission.handle(req, res))) res.writeHead(404).end();
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const { port } = server.address() as AddressInfo;
  const origin = `http://127.0.0.1:${port}`;
  return {
    port,
    submission,
    close() {
      server.close();
      server.closeAllConnections();
    },
  };
}
