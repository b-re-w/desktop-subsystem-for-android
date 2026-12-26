// The worker a page draws the guest's apps in. The page posts it:
//
//   { serve: MessagePort }         one of the guest's graphics connections
//   { process: MessagePort }       the connection that lives as long as a guest process
//   { attach: id, canvas }         the OffscreenCanvas that shows a guest display
//   { hide: id }, { unhide: id }   the window of a display is out of sight, or seen again
//
// and it posts { ready: true } once it draws, { failed: why } when it cannot, and
// { sized: id, width, height } when a display's frames take another size.
import init, { Graphics } from "./dsx_gfx_webgpu.js";

const opened = init().then(() => Graphics.open());
opened.then(
  () => postMessage({ ready: true }),
  (why) => postMessage({ failed: String(why?.message ?? why) }),
);

const sized = (id, width, height) => postMessage({ sized: id, width, height });

addEventListener("message", async ({ data }) => {
  const graphics = await opened.catch(() => null);
  if (!graphics) return;
  if (data.serve) graphics.serve(data.serve);
  else if (data.process) graphics.serveProcess(data.process);
  else if (data.canvas) graphics.attach(data.attach, data.canvas, sized);
  else if (data.hide !== undefined) graphics.hide(data.hide);
  else if (data.unhide !== undefined) graphics.unhide(data.unhide);
});
