import type { RequestMethodName, RequestMethods } from '@/protocol'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'

export function integrationRequest<M extends Extract<RequestMethodName, `integration.${string}`>>(
  nodeId: string,
  method: M,
  params: RequestMethods[M]['params'],
): Promise<RequestMethods[M]['result']> {
  return rpc().request<RequestMethods[M]['result']>(nodeId, method, params)
}

export function integrationUnavailable(error: unknown): boolean {
  return error instanceof RpcCallError && error.kind === 'rpc'
    && (error.code === 'forbidden' || error.code === 'unsupported' || error.rpc?.code === -32601)
}
