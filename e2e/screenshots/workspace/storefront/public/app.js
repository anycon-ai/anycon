const grid = document.getElementById('grid')
const status = document.getElementById('shop-status')
const count = document.getElementById('cart-count')
let inCart = 0

const price = (cents) => `$${(cents / 100).toFixed(2)}`

function card(product) {
  const el = document.createElement('article')
  el.className = 'card'
  el.innerHTML = `
    <div class="swatch" style="background:${product.glaze}"><i></i></div>
    <h3>${product.name}</h3>
    <p>${product.note}</p>
    <div class="row"><strong>${price(product.price)}</strong><button type="button">Add</button></div>`
  el.querySelector('button').addEventListener('click', () => {
    inCart += 1
    count.textContent = String(inCart)
  })
  return el
}

const products = await fetch('products.json').then((res) => res.json())
grid.replaceChildren(...products.map(card))
status.textContent = `${products.length} pieces`
