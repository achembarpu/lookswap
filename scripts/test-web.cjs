const assert = require('node:assert/strict');
const { execFileSync, spawn } = require('node:child_process');
const { mkdtemp, readFile, rm } = require('node:fs/promises');
const { tmpdir } = require('node:os');
const path = require('node:path');
const { chromium } = require('playwright');

const site = path.resolve(__dirname, '../target/pages');
const project = '/lookswap/';
const cube = 'LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n';
const fixture = (name, text) => ({ name, mimeType: 'application/octet-stream', buffer: Buffer.from(text) });

const xmp = '<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="+1.00"/></rdf:RDF></x:xmpmeta>';

function dngPacket(xml, bigEndian = false) {
  const write = (value, size) => {
    const field = Buffer.alloc(size);
    const method = bigEndian ? 'writeUIntBE' : 'writeUIntLE';
    field[method](value, 0, size);
    return field;
  };
  const entry = (tag, type, count, value) =>
    Buffer.concat([write(tag, 2), write(type, 2), write(count, 4), value]);
  const packet = Buffer.from(xml);
  const xmpEntry = xml ? [entry(700, bigEndian ? 7 : 1, packet.length, write(38, 4))] : [];
  return Buffer.concat([
    Buffer.from(bigEndian ? 'MM' : 'II'), write(42, 2), write(8, 4),
    write(xmpEntry.length + 1, 2), ...xmpEntry,
    entry(50706, 1, 4, Buffer.from([1, 4, 0, 0])), write(0, 4), packet,
  ]);
}

async function main() {
  const scratch = await mkdtemp(path.join(tmpdir(), 'preset-browser-'));
  const server = spawn('python3', ['-u', '-m', 'http.server', '0', '--bind', '127.0.0.1', '--directory', site]);
  let browser;
  try {
    const port = await new Promise((resolve, reject) => {
      server.once('error', reject);
      server.once('exit', code => reject(new Error(`Static server stopped (${code})`)));
      server.stdout.once('data', data => {
        const port = String(data).match(/port (\d+)/)?.[1];
        port ? resolve(port) : reject(new Error(`Could not find static server port: ${data}`));
      });
    });
    const channel = process.env.PRESET_BROWSER_CHANNEL || 'chrome';
    browser = await chromium.launch(channel === 'chromium' ? {} : { channel });
    const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
    const page = await context.newPage();
    const errors = [];
    const requests = [];
    let wasmResponse;
    await context.route('**/*', route => {
      // Record worker fetches and all page network requests, including blocked requests.
      requests.push(route.request().url());
      return route.continue();
    });
    page.on('pageerror', error => errors.push(error.message));
    context.on('response', response => {
      if (response.url().endsWith('/converter.wasm')) wasmResponse = response;
    });
    await page.goto(`http://127.0.0.1:${port}${project}`);
    await page.locator('#export-form[data-ready=true]').waitFor();
    assert.equal(await page.getByRole('heading', { level: 1 }).textContent(), 'Lookswap');
    const panels = await page.locator('.panel').evaluateAll(nodes =>
      nodes.map(node => [node.offsetWidth, node.offsetHeight]));
    assert.deepEqual(panels[0], panels[1]);
    await page.getByText('Supported inputs').click();
    assert(await page.locator('.formats li').filter({ hasText: '.dng' }).isVisible());
    await page.getByText('Supported inputs').click();
    assert.equal(wasmResponse?.status(), 200);
    assert.match(wasmResponse.headers()['content-type'], /application\/wasm/);
    assert(wasmResponse.url().endsWith(`${project}converter.wasm`));
    const screenshot = process.env.PRESET_SCREENSHOT;
    if (screenshot) await page.screenshot({ path: screenshot, fullPage: true });
    await page.setViewportSize({ width: 390, height: 844 });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    const mobilePanels = await page.locator('.panel').evaluateAll(nodes =>
      nodes.map(node => ({ top: node.getBoundingClientRect().top, bottom: node.getBoundingClientRect().bottom })));
    assert(mobilePanels[0].bottom <= mobilePanels[1].top);
    await page.setViewportSize({ width: 1440, height: 1000 });
    const initialRequestCount = requests.length;
    await context.setOffline(true);

    const clear = async () => {
      if (await page.getByRole('button', { name: 'Clear all' }).isVisible()) {
        await page.getByRole('button', { name: 'Clear all' }).click();
      }
    };
    const setFiles = async value => {
      await clear();
      await page.locator('#files').setInputFiles(value);
    };
    const convert = async (target, count, filename) => {
      await page.getByLabel('Output format').selectOption(target);
      await page.getByRole('button', { name: 'Convert presets' }).click();
      await page.getByText(new RegExp(`^${count} presets? converted`)).waitFor({ timeout: 5000 });
      const [download] = await Promise.all([
        page.waitForEvent('download'),
        page.getByRole('link', { name: /^Download / }).click(),
      ]);
      assert.equal(download.suggestedFilename(), filename);
      assert(await page.getByRole('button', { name: 'Convert presets' }).isHidden());
      const output = path.join(scratch, filename);
      await download.saveAs(output);
      return output;
    };

    const drag = await page.evaluateHandle(({ cube }) => {
      const data = new DataTransfer();
      data.items.add(new File([cube], 'First.cube'));
      data.items.add(new File([cube.replace('1 1 1', '.95 1 1')], 'Second.cube'));
      return data;
    }, { cube });
    await page.locator('#drop').dispatchEvent('drop', { dataTransfer: drag });
    await page.getByText('Second.cube', { exact: true }).waitFor();
    await page.getByLabel('Collection name').fill('Browser Test');
    const packageZip = await convert('photomator', 2, 'Browser Test.adjustments.zip');
    assert(await page.getByText('Unzip the download', { exact: false }).isVisible());
    await page.getByLabel('Collection name').fill('Revised');
    assert(await page.getByRole('button', { name: 'Convert presets' }).isEnabled());
    assert(await page.getByRole('link', { name: /^Download / }).isHidden());
    await page.getByLabel('Collection name').fill('Browser Test');
    execFileSync('python3', ['-c', `
import pathlib, plistlib, sys, zipfile
archive = zipfile.ZipFile(sys.argv[1])
assert archive.testzip() is None
root = 'Browser Test.adjustments/'
assert len(archive.namelist()) == 4 and all(name.startswith(root) for name in archive.namelist())
def load(name): return plistlib.loads(archive.read(root + name))
collection, = load('Adjustments-LibraryInfo.plist')['collections-list']
info = load(f'collections/{collection}.plist')
assert info['name'] == 'Browser Test' and len(info['presets-list']) == 2
names = {load(f'presets/{key}.plist')['name'] for key in info['presets-list']}
assert names == {'First', 'Second'}
archive.extractall(sys.argv[2])
`, packageZip, scratch]);
    await setFiles(packageZip);
    const cubeZip = await convert('cube', 2, 'Browser Test.zip');
    assert.match(execFileSync('unzip', ['-Z1', cubeZip], { encoding: 'utf8' }), /First\.cube[\s\S]*Second\.cube/);

    await clear();
    await page.locator('#folder').setInputFiles(path.join(scratch, 'Browser Test.adjustments'));
    const capture = await convert('captureone', 2, 'Browser Test.costylepack');
    assert.match(execFileSync('unzip', ['-Z1', capture], { encoding: 'utf8' }), /\.costyle\.[^\n]+\.icc/);
    await setFiles(capture);
    await convert('xmp', 2, 'Browser Test.zip');

    await setFiles(fixture('Only.cube', cube));
    const profile = await convert('icc', 1, 'Only.icc');
    await setFiles(profile);
    await convert('hald', 1, 'Only.png');
    await setFiles(path.join(scratch, 'Only.png'));
    await convert('spi3d', 1, 'Only.spi3d');
    await setFiles(path.join(scratch, 'Only.spi3d'));
    await convert('threedl', 1, 'Only.3dl');

    const loadCube = async input => {
      await setFiles(input);
      return readFile(await convert('cube', 1, 'Camera.cube'), 'utf8');
    };
    const fromXmp = await loadCube(fixture('Camera.xmp', xmp));
    for (const bigEndian of [false, true]) {
      assert.equal(await loadCube(fixture('Camera.dng', dngPacket(xmp, bigEndian))), fromXmp);
    }
    if (process.env.PRESET_TEST_DNG) {
      const actual = await readFile(process.env.PRESET_TEST_DNG);
      const sidecar = execFileSync('exiftool', ['-b', '-XMP', process.env.PRESET_TEST_DNG]);
      assert.equal(await loadCube(fixture('Camera.dng', actual)),
        await loadCube(fixture('Camera.xmp', sidecar)));
    }

    await setFiles([
      fixture('Broken.cube', 'wrong'),
      fixture('Truncated.dng', dngPacket(xmp).subarray(0, 40)),
      fixture('Unedited.dng', dngPacket('')),
    ]);
    await page.getByRole('button', { name: 'Convert presets' }).click();
    const alert = page.getByRole('alert');
    await alert.getByText(/DNG has no embedded XMP/).waitFor();
    assert.match(await alert.textContent(), /Broken/);
    assert.match(await alert.textContent(), /invalid DNG XMP offset or length/);
    assert(await page.getByRole('link', { name: /^Download / }).isHidden());

    await setFiles([fixture('Good.cube', cube), fixture('Broken.zip', 'invalid ZIP')]);
    await convert('cube', 1, 'Good.cube');
    await page.getByText(/Broken\.zip:/).waitFor();
    assert.equal(requests.length, initialRequestCount, `Unexpected conversion traffic: ${requests.slice(initialRequestCount)}`);
    assert.deepEqual(errors, []);
    console.log(`Chrome ${browser.version()} passed: project subpath, WASM, drag/drop, folders, ZIP manifests, ICC and Capture One round trips, DNG/XMP parity, offline conversion, and errors.`);
  } finally {
    await browser?.close();
    server.kill();
    await rm(scratch, { recursive: true, force: true });
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
