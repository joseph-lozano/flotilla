import { start } from "./fake-apns.mjs";

export default async function ({ provide }) {
  const server = await start();
  provide("apnsPort", server.address().port);
  return () => new Promise((resolve) => server.close(resolve));
}
