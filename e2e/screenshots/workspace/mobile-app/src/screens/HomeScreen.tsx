import { FlatList, Text, View } from 'react-native'

import { useProducts } from '../useProducts'

export function HomeScreen() {
  const { products, loading } = useProducts()
  if (loading) return <Text>Loading…</Text>
  return (
    <FlatList
      data={products}
      keyExtractor={(item) => item.sku}
      renderItem={({ item }) => (
        <View>
          <Text>{item.name}</Text>
          <Text>${(item.price / 100).toFixed(2)}</Text>
        </View>
      )}
    />
  )
}
