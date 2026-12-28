self.addEventListener('push', (event) => {
  const { title, body, channel, path } = event.data.json();
  event.waitUntil((async () => {
    const windows = await self.clients.matchAll({ type: 'window' });
    // O Safari cancela os avisos de quem recebe um e não mostra nada.
    if (windows.some((page) => page.focused) && /Chrome|Firefox/.test(navigator.userAgent)) return;
    await self.registration.showNotification(title, { body, tag: `canal-${channel}`, renotify: true, icon: '/icone-192.png', data: path });
  })());
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  event.waitUntil((async () => {
    const [page] = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    if (!page) return self.clients.openWindow(event.notification.data);
    page.postMessage({ path: event.notification.data });
    await page.focus();
  })());
});
