import { useEffect, useState } from 'react'

export interface Product {
  sku: string
  name: string
  price: number
}

export function useProducts() {
  const [products, setProducts] = useState<Product[]>([])
  const [loading, setLoading] = useState(true)

  useEffect(() => {
    fetch('https://api.example.com/products')
      .then((res) => res.json())
      .then((data: Product[]) => setProducts(data))
      .finally(() => setLoading(false))
  }, [])

  return { products, loading }
}
