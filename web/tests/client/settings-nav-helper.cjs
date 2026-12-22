'use strict';
// Opens a Settings page on a wide screen the way a person does: its group first (when another one is open), then the page.
exports.openSettingsNav = async (d, slug) => {
  const page = () => d.q(`[data-settings-page-btn="${slug}"]`);
  if (!page()) {
    const { SETTINGS_GROUPS } = await d.ssr('/src/v2/lib/settings-search.ts');
    const group = SETTINGS_GROUPS.find((g) => g.pages.some((p) => p.toLowerCase().replace(/ /g, '-') === slug));
    await d.click(d.q(`[data-settings-group-btn="${group.id}"]`));
    await d.waitFor(page, { what: `the ${slug} page under ${group.id}` });
  }
  await d.click(page());
};
