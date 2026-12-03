// Basecamp Supply Co. inventory. The Halden tent is on sale here but ships oversize, which
// makes it dearer than Northpeak (shop/) once shipping is added: 264.50 + 29.00 = 293.50 > 289.00.
const ITEMS = [
  { sku: 'BC-7741', title: 'Stormline Rain Jacket - Men\'s', cat: 'Clothing', price: 139, ship: 0 },
  { sku: 'BC-2210', title: 'Trailmate 32 Pack', cat: 'Packs', price: 104.99, ship: 0 },
  { sku: 'BC-5120', title: 'Halden Ultralight 2 Tent (2-person)', cat: 'Shelter', price: 264.5, was: 310, ship: 29, shipNote: 'Oversize item: flat-rate freight shipping $29.00. Free-shipping offers do not apply.' },
  { sku: 'BC-5121', title: 'Halden Ultralight 2 Footprint', cat: 'Shelter', price: 39, ship: 0 },
  { sku: 'BC-5300', title: 'Pinecrest 4 Family Tent', cat: 'Shelter', price: 329, was: 349, ship: 29, shipNote: 'Oversize item: flat-rate freight shipping $29.00.' },
  { sku: 'BC-6012', title: 'Down Sleeping Bag -5°C', cat: 'Sleep', price: 279, ship: 0 },
  { sku: 'BC-6020', title: 'Foam Sleeping Pad', cat: 'Sleep', price: 34.95, ship: 0 },
  { sku: 'BC-8001', title: 'Titanium Spork', cat: 'Kitchen', price: 12.5, ship: 0 },
  { sku: 'BC-8010', title: 'Backpacking Stove Mini', cat: 'Kitchen', price: 42, ship: 0 },
  { sku: 'BC-9100', title: 'Headlamp 400 lm', cat: 'Lighting', price: 36, was: 45, ship: 0 },
  { sku: 'BC-2244', title: 'Harbor 34 Roll-Top Pack', cat: 'Packs', price: 132, ship: 0 },
];
const fmt = (n) => '$' + n.toFixed(2);
