// Development only: how long one AniSora block takes when ggml's Vulkan backend does all of it
// (integer dot products, flash attention) instead of DirectML around the FFN. Random weights and
// inputs of the real shapes; no pack, no picture. Build with build-bench.cmd.
//   block-bench.exe [part of the GPU's name = 6950] [tokens = 3168] [runs = 10]
// It tries the ways to do self attention first, then the whole block with the fastest.
#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <string>
#include <vector>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
static void shmem(int kib){SetEnvironmentVariableA("CCM_FA_SHMEM_KIB",std::to_string(kib).c_str());}
#else
static void shmem(int kib){setenv("CCM_FA_SHMEM_KIB",std::to_string(kib).c_str(),1);}
#endif
#include "ggml.h"
#include "ggml-alloc.h"
#include "ggml-backend.h"
#include "ggml-vulkan.h"
using T=ggml_tensor*;
static void need(bool ok,const char* what){if(!ok){fprintf(stderr,"FAILED: %s\n",what);std::exit(1);}}
static uint32_t seed=0x9e3779b9u;
static uint32_t next(){seed^=seed<<13;seed^=seed>>17;seed^=seed<<5;return seed;}
static float gauss(){ // near enough: twelve uniforms
 float s=-6;for(int i=0;i<12;i++)s+=(next()>>8)/16777216.f;return s;
}
constexpr int64_t D=5120,F=13824,H=40,C=128;
struct Bench {
 ggml_backend_t be{};ggml_context* c{};ggml_backend_buffer_t buf{};int64_t L;int runs;
 struct Fill{T t;float scale;};std::vector<Fill> fills;
 T dense(int64_t a,int64_t b,int64_t n,float scale,ggml_type ty=GGML_TYPE_F32){T t=ggml_new_tensor_3d(c,ty,a,b,n);fills.push_back({t,scale});return t;}
 T weight(int64_t k,int64_t n){T t=ggml_new_tensor_2d(c,GGML_TYPE_Q4_0,k,n);fills.push_back({t,0});return t;}
 void upload(){
  buf=ggml_backend_alloc_ctx_tensors(c,be);need(buf,"weights on the GPU");
  std::vector<float> pool(1<<20);for(auto& x:pool)x=gauss();
  for(auto& f:fills){
   std::vector<uint8_t> raw(ggml_nbytes(f.t));const size_t n=ggml_nelements(f.t),at=next()&1023;
   if(f.t->type==GGML_TYPE_Q4_0){ // blocks of an f16 scale (0.003) and 32 random 4-bit values
    for(size_t i=0;i<raw.size();i+=18){uint16_t h=0x1a25;std::memcpy(&raw[i],&h,2);for(int j=0;j<4;j++){uint32_t r=next();std::memcpy(&raw[i+2+4*j],&r,4);}}
   }else for(size_t i=0;i<n;i++){
    const float v=f.scale*pool[(i+at+i/1000003)&(pool.size()-1)];
    if(f.t->type==GGML_TYPE_F16){ggml_fp16_t h=ggml_fp32_to_fp16(v);std::memcpy(&raw[i*2],&h,2);}else std::memcpy(&raw[i*4],&v,4);
   }
   ggml_backend_tensor_set(f.t,raw.data(),0,raw.size());
  }
 }
 // Builds the graph, runs it, prints the median time; `check` sees the result once.
 double time(const char* name,const std::function<T(ggml_context*)>& build,const std::function<void(T)>& check=nullptr){
  ggml_context* g=ggml_init({4*1024*1024,nullptr,true});T out=build(g);
  ggml_cgraph* gr=ggml_new_graph(g);ggml_build_forward_expand(gr,out);
  for(int i=0;i<ggml_graph_n_nodes(gr);i++){T n=ggml_graph_node(gr,i);if(!ggml_backend_supports_op(be,n)){printf("%-34s not supported: %s\n",name,ggml_op_name(n->op));ggml_free(g);return 1e9;}}
  ggml_gallocr_t al=ggml_gallocr_new(ggml_backend_get_default_buffer_type(be));need(ggml_gallocr_alloc_graph(al,gr),"work buffers");
  std::vector<double> ms;
  for(int i=0;i<runs+2;i++){
   const auto t=std::chrono::steady_clock::now();
   need(ggml_backend_graph_compute(be,gr)==GGML_STATUS_SUCCESS,name);ggml_backend_synchronize(be);
   if(i>=2)ms.push_back(std::chrono::duration<double,std::milli>(std::chrono::steady_clock::now()-t).count());
  }
  std::sort(ms.begin(),ms.end());
  std::vector<float> v(ggml_nelements(out));ggml_backend_tensor_get(out,v.data(),0,v.size()*4);
  bool finite=true;for(float x:v)finite&=std::isfinite(x);
  printf("%-34s median %7.1f ms, best %7.1f, worst %7.1f, work %5.0f MB%s\n",name,ms[ms.size()/2],ms[0],ms.back(),ggml_gallocr_get_buffer_size(al,0)/1048576.,finite?"":"  NOT FINITE");
  if(check)check(out);
  fflush(stdout);ggml_gallocr_free(al);ggml_free(g);return ms[ms.size()/2];
 }
};
// How self attention is done. 0: flash, keys and values as the products leave them (a token's 40 heads
// together, so one head's rows are 10 KB apart); 1: flash, each head's rows together; 2: with a table of
// weights, ten heads at a time. `kib`: see CCM_FA_SHMEM_KIB in the patch.
struct Way{int how,kib;};
static T by_head(ggml_context* g,T t){return ggml_permute(g,t,0,2,1,3);} // [C, H, tokens] <-> [C, tokens, H]
static T attend(ggml_context* g,T q,T k,T v,int how=0){
 const float scale=1/std::sqrt((float)C);
 if(how==0)return ggml_flash_attn_ext(g,by_head(g,q),by_head(g,k),by_head(g,v),nullptr,scale,0,0);
 T kk=ggml_cast(g,by_head(g,k),GGML_TYPE_F16),vv=ggml_cast(g,how==1?by_head(g,v):ggml_permute(g,v,1,2,0,3),GGML_TYPE_F16);
 if(how==1)return ggml_flash_attn_ext(g,by_head(g,q),kk,vv,nullptr,scale,0,0);
 T qq=ggml_cont(g,by_head(g,q)),all=nullptr;
 for(int64_t h=0;h<H;h+=10){
  auto part=[&](T t){return ggml_view_3d(g,t,t->ne[0],t->ne[1],10,t->nb[1],t->nb[2],h*t->nb[2]);};
  T w=ggml_soft_max_ext_inplace(g,ggml_mul_mat(g,part(kk),part(qq)),nullptr,scale,0);
  T y=ggml_mul_mat(g,part(vv),w);all=all?ggml_concat(g,all,y,2):y;
 }
 return ggml_cont(g,by_head(g,all));
}
template<class V> static std::vector<float> floats(T t){std::vector<V> r(ggml_nelements(t));ggml_backend_tensor_get(t,r.data(),0,ggml_nbytes(t));std::vector<float> f(r.size());
 for(size_t i=0;i<r.size();i++){if constexpr(sizeof(V)==2)f[i]=ggml_fp16_to_fp32(r[i]);else f[i]=r[i];}return f;}
int main(int argc,char** argv){
 const std::string want=argc>1?argv[1]:"6950";
 Bench b;b.L=argc>2?std::atoll(argv[2]):3168;b.runs=argc>3?std::atoi(argv[3]):10;const int64_t L=b.L;
 int dev=-1;for(int i=0;i<ggml_backend_vk_get_device_count();i++){char n[256];ggml_backend_vk_get_device_description(i,n,sizeof n);printf("Vulkan %d: %s\n",i,n);if(dev<0&&std::string(n).find(want)!=std::string::npos)dev=i;}
 need(dev>=0,"no Vulkan device of that name");
 b.be=ggml_backend_vk_init(dev);need(b.be,"Vulkan");
 b.c=ggml_init({4*1024*1024,nullptr,true});
 printf("%lld tokens, %d runs\n",(long long)L,b.runs);
 T x=b.dense(D,L,1,1),e[6];for(auto& t:e)t=b.dense(D,1,1,.1f);
 T wq=b.weight(D,D),wk=b.weight(D,D),wv=b.weight(D,D),wo=b.weight(D,D),wq2=b.weight(D,D),wo2=b.weight(D,D),up=b.weight(D,F),down=b.weight(F,D);
 T bias=b.dense(D,1,1,.01f),bias_up=b.dense(F,1,1,.01f),rms=b.dense(D,1,1,1),n2w=b.dense(D,1,1,1),n2b=b.dense(D,1,1,.1f),one=b.dense(1,1,1,1);
 T turn=b.dense(C,C,1,.0884f),co=b.dense(C,1,L,.7f),si=b.dense(C,1,L,.7f); // the size of the real ones; not a rotation
 T q=b.dense(C,H,L,1),k=b.dense(C,H,L,1,GGML_TYPE_F16),v=b.dense(C,H,L,1,GGML_TYPE_F16);
 T tk=b.dense(C,H,512,1,GGML_TYPE_F16),tv=b.dense(C,H,512,1,GGML_TYPE_F16),ik=b.dense(C,H,257,1,GGML_TYPE_F16),iv=b.dense(C,H,257,1,GGML_TYPE_F16);
 b.upload();{const float o=1;ggml_backend_tensor_set(one,&o,0,4);}
 // Flash attention against the plain sum on the CPU, for three tokens.
 auto against=[&](T kk,T vv){return [&,kk,vv](T out){
  const auto Q=floats<float>(q),K=floats<ggml_fp16_t>(kk),V=floats<ggml_fp16_t>(vv),O=floats<float>(out);const int64_t n=kk->ne[2];double off=0,all=0;
  for(int64_t t:{(int64_t)0,L/2,L-1})for(int64_t h=0;h<H;h++){
   std::vector<double> w(n);double top=-1e30,sum=0;
   for(int64_t j=0;j<n;j++){double d=0;for(int64_t i=0;i<C;i++)d+=(double)Q[(t*H+h)*C+i]*K[(j*H+h)*C+i];w[j]=d/std::sqrt((double)C);top=std::max(top,w[j]);}
   for(auto& y:w)sum+=y=std::exp(y-top);
   for(int64_t i=0;i<C;i++){double r=0;for(int64_t j=0;j<n;j++)r+=w[j]*V[(j*H+h)*C+i];r/=sum;const double got=O[(t*H+h)*C+i];off+=(got-r)*(got-r);all+=r*r;}
  }
  printf("%-34s error %.5f\n","  against the CPU",std::sqrt(off/all));};};
 b.time("one 5120x5120 product",[&](ggml_context* g){return ggml_mul_mat(g,wq,x);});
 b.time("FFN up",[&](ggml_context* g){return ggml_mul_mat(g,up,x);});
 const std::vector<std::pair<const char*,Way>> ways={
  {"self: flash",{0,0}},{"self: flash, 20 KiB",{0,20}},{"self: flash, 26 KiB",{0,26}},{"self: flash, 32 KiB",{0,32}},
  {"self: flash, heads apart",{1,0}},{"self: flash, heads apart, 20 KiB",{1,20}},{"self: flash, heads apart, 26 KiB",{1,26}},{"self: flash, heads apart, 32 KiB",{1,32}},
  {"self: with a table",{2,0}}};
 Way way{};const char* fastest="";double least=1e9;
 for(auto& [name,w]:ways){
  shmem(w.kib);const double ms=b.time(name,[&,how=w.how](ggml_context* g){return attend(g,q,k,v,how);},against(k,v));
  if(ms<least){least=ms;way=w;fastest=name;}
 }
 printf("fastest: %s\n",fastest);shmem(way.kib);
 b.time("text attention",[&](ggml_context* g){return attend(g,q,tk,tv);},against(tk,tv));
 b.time("picture attention",[&](ggml_context* g){return attend(g,q,ik,iv);},against(ik,iv));
 auto lin=[&](ggml_context* g,T w,T h,T o){return ggml_add(g,ggml_mul_mat(g,w,h),o);};
 auto heads=[&](ggml_context* g,T h){return ggml_reshape_3d(g,h,C,H,L);};
 auto normed=[&](ggml_context* g,T h){return heads(g,ggml_mul(g,ggml_rms_norm(g,h,1e-6f),rms));};
 auto rope=[&](ggml_context* g,T h){return ggml_add(g,ggml_mul(g,h,co),ggml_mul(g,ggml_mul_mat(g,turn,h),si));};
 auto shifted=[&](ggml_context* g,T h,T shift,T scale){return ggml_add(g,ggml_mul(g,ggml_norm(g,h,1e-6f),ggml_add(g,scale,one)),shift);};
 auto prefix=[&](ggml_context* g){
  T h=shifted(g,x,e[0],e[1]);
  T qq=rope(g,normed(g,lin(g,wq,h,bias))),kk=rope(g,normed(g,lin(g,wk,h,bias))),vv=heads(g,lin(g,wv,h,bias));
  if(way.how==0){kk=ggml_cast(g,kk,GGML_TYPE_F16);vv=ggml_cast(g,vv,GGML_TYPE_F16);}
  T a=attend(g,qq,kk,vv,way.how);
  T y=ggml_add(g,x,ggml_mul(g,lin(g,wo,ggml_reshape_2d(g,a,D,L),bias),e[2]));
  T n=ggml_add(g,ggml_mul(g,ggml_norm(g,y,1e-6f),n2w),n2b);
  T q2=normed(g,lin(g,wq2,n,bias));
  T s=ggml_add(g,attend(g,q2,tk,tv),attend(g,q2,ik,iv));
  return ggml_add(g,y,lin(g,wo2,ggml_reshape_2d(g,s,D,L),bias));
 };
 b.time("all before the FFN",prefix);
 b.time("whole block",[&](ggml_context* g){
  T y=prefix(g),h=ggml_gelu(g,lin(g,up,shifted(g,y,e[3],e[4]),bias_up));
  return ggml_add(g,y,ggml_mul(g,lin(g,down,h,bias),e[5]));
 });
 ggml_backend_buffer_free(b.buf);ggml_free(b.c);ggml_backend_free(b.be);return 0;
}
