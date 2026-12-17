const byId = id => document.getElementById(id);
const files = byId('files');
const folder = byId('folder');
const fileList = byId('file-list');
const drop = byId('drop');
const format = byId('format');
const title = byId('title');
const convert = byId('convert');
const form = byId('export-form');
const result = byId('result');
const download = byId('download');
const limit = 128 * 1024 * 1024;
const maxFiles = 4096;
const selected = new Map();
const sizes = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });
let ready = false;
let busy = false;
let reading = false;
let downloadUrl;

const worker = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' });

function hideResult() {
  result.hidden = true;
  byId('error').hidden = true;
  if (downloadUrl) URL.revokeObjectURL(downloadUrl);
  downloadUrl = undefined;
  download.removeAttribute('href');
  download.hidden = true;
  convert.hidden = false;
}

function controls() {
  const locked = busy || reading;
  convert.disabled = !ready || locked || !selected.size;
  for (const id of ['choose-files', 'choose-folder', 'clear', 'format', 'title']) {
    byId(id).disabled = locked;
  }
  for (const button of fileList.querySelectorAll('button')) button.disabled = locked;
  if (ready) convert.textContent = busy ? 'Converting…' : 'Convert presets';
}

function fileSize(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  const [unit, scale] = bytes < 1024 ** 2 ? ['KB', 1024] : ['MB', 1024 ** 2];
  return `${sizes.format(bytes / scale)} ${unit}`;
}

function renderFiles() {
  const rows = [...selected.values()].map(({ path, file }) => {
    const row = document.createElement('li');
    const name = document.createElement('span');
    name.className = 'file-name';
    name.textContent = path;
    const size = document.createElement('span');
    size.className = 'file-size';
    size.textContent = fileSize(file.size);
    const remove = document.createElement('button');
    remove.type = 'button';
    remove.className = 'quiet remove';
    remove.textContent = '×';
    remove.setAttribute('aria-label', `Remove ${path}`);
    remove.onclick = () => {
      const index = [...selected.keys()].indexOf(path);
      selected.delete(path);
      byId('input-notice').hidden = true;
      hideResult();
      renderFiles();
      (fileList.querySelectorAll('button')[Math.min(index, selected.size - 1)] ?? byId('choose-files')).focus();
    };
    row.append(name, size, remove);
    return row;
  });
  fileList.replaceChildren(...rows);
  fileList.hidden = !rows.length;
  byId('clear').hidden = !rows.length;
  controls();
}

function updateFormat() {
  const native = format.value === 'photomator';
  const capture = format.value === 'captureone';
  byId('title-label').textContent = native ? 'Collection name' : capture ? 'Pack name' : 'Batch name (optional)';
}

function notice(message) {
  const status = byId('input-notice');
  status.hidden = !message;
  status.textContent = message;
}

function add(entries) {
  let total = [...selected.values()].reduce((sum, { file }) => sum + file.size, 0);
  let duplicates = 0;
  let oversized = false;
  for (const { path, file } of entries) {
    if (path.split('/').some(part => part.startsWith('.') || part === '__MACOSX')) continue;
    if (selected.has(path)) {
      duplicates++;
    } else if (total + file.size > limit || selected.size >= maxFiles) {
      oversized = true;
    } else {
      selected.set(path, { path, file });
      total += file.size;
    }
  }
  const diagnostics = [];
  if (duplicates) diagnostics.push(`${duplicates} file(s) with matching paths were skipped.`);
  if (oversized) diagnostics.push('Some files exceeded the batch limit of 128 MiB or 4,096 files.');
  notice(diagnostics.join(' '));
  hideResult();
  renderFiles();
}

async function walk(entry, entries) {
  if (entries.length > maxFiles || entry.name.startsWith('.') || entry.name === '__MACOSX') return;
  if (entry.isFile) {
    const file = await new Promise((resolve, reject) => entry.file(resolve, reject));
    entries.push({ path: entry.fullPath.slice(1), file });
    return;
  }
  if (!entry.isDirectory) return;
  const reader = entry.createReader();
  while (entries.length <= maxFiles) {
    const batch = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
    if (!batch.length) return;
    for (const child of batch) await walk(child, entries);
  }
}

byId('choose-files').onclick = () => files.click();
byId('choose-folder').onclick = () => folder.click();
for (const input of [files, folder]) {
  input.onchange = () => {
    add(Array.from(input.files, file => ({ path: file.webkitRelativePath || file.name, file })));
    input.value = '';
  };
}
byId('clear').onclick = () => {
  selected.clear();
  hideResult();
  notice('');
  renderFiles();
  byId('choose-files').focus();
};
format.onchange = () => { hideResult(); updateFormat(); };
title.oninput = hideResult;

// Cancel the browser's file navigation even if a drop misses the drop zone.
for (const event of ['dragover', 'drop']) {
  document.addEventListener(event, event => {
    if (event.dataTransfer.types.includes('Files')) event.preventDefault();
  });
}
drop.addEventListener('dragover', event => {
  if (!event.dataTransfer.types.includes('Files')) return;
  event.preventDefault();
  event.dataTransfer.dropEffect = busy || reading ? 'none' : 'copy';
  if (!busy && !reading) drop.classList.add('active');
});
drop.addEventListener('dragleave', event => {
  if (!drop.contains(event.relatedTarget)) drop.classList.remove('active');
});
drop.addEventListener('drop', async event => {
  drop.classList.remove('active');
  if (!event.dataTransfer.types.includes('Files') || busy || reading) return;
  event.preventDefault();
  const entries = [];
  const items = Array.from(event.dataTransfer.items, item => item.webkitGetAsEntry?.()).filter(Boolean);
  const fallback = Array.from(event.dataTransfer.files, file => ({ path: file.name, file }));
  reading = true;
  controls();
  try {
    for (const entry of items) await walk(entry, entries);
    add(items.length ? entries : fallback);
  } catch (error) {
    notice(`Could not read the dropped files. Try Choose files or Choose folder. ${error.message}`);
  } finally {
    reading = false;
    controls();
  }
});

function showError(message) {
  const error = byId('error');
  error.hidden = false;
  error.textContent = message;
}

worker.onmessage = ({ data }) => {
  if (data.ready) {
    ready = true;
    form.dataset.ready = 'true';
    controls();
    return;
  }
  if (data.startupError) {
    convert.textContent = 'Converter unavailable';
    showError(data.startupError);
    return;
  }
  busy = false;
  controls();
  if (data.error) {
    showError(data.error);
    return;
  }
  const { converted, notes, errors } = data.report;
  byId('result-message').textContent = `${converted} ${converted === 1 ? 'preset' : 'presets'} converted${errors.length ? ` · ${errors.length} skipped` : ''}`;
  downloadUrl = URL.createObjectURL(new Blob([data.bytes], { type: 'application/octet-stream' }));
  download.href = downloadUrl;
  download.download = data.name;
  download.textContent = 'Download';
  download.setAttribute('aria-label', `Download ${data.name}`);
  convert.hidden = true;
  byId('import-help').hidden = format.value !== 'photomator';
  download.hidden = false;
  const messages = [...errors, ...notes].map(text => {
    const item = document.createElement('li');
    item.textContent = text;
    return item;
  });
  byId('messages').replaceChildren(...messages);
  byId('report').hidden = !messages.length;
  byId('report').open = errors.length > 0;
  result.hidden = false;
  download.focus();
};
worker.onerror = () => {
  ready = false;
  busy = false;
  controls();
  convert.textContent = 'Converter unavailable';
  showError('The conversion worker stopped. Reload this page and try a smaller batch.');
};
form.onsubmit = event => {
  event.preventDefault();
  if (convert.disabled || convert.hidden) return;
  hideResult();
  busy = true;
  controls();
  worker.postMessage({ files: [...selected.values()], target: format.value, title: title.value.trim() || 'Converted Presets' });
};
updateFormat();
