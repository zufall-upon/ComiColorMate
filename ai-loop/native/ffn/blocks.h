#pragma once
// AniSora's 40 transformer blocks in ggml's Vulkan backend alone: no DirectML, no shared buffers. One set
// of weights serves every size (a face, a body). They come straight from the installed pack
// (stack_w_bs32_lx.bin) and are repacked into ggml's Q4_0 on the way to the GPU. The arithmetic is that of
// tools/anisora-fast/*.onnx; blocks-test.cpp compares the two.
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <filesystem>
#include <fstream>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>
#if defined(_M_X64) || defined(__x86_64__)
#include <emmintrin.h>
#endif
#include "ggml.h"
#include "ggml-alloc.h"
#include "ggml-backend.h"
#include "ggml-vulkan.h"
#include "ffn-check.h"
namespace blocks {
using T=ggml_tensor*;using G=ggml_context*;using Clock=std::chrono::steady_clock;
constexpr int64_t D=5120,F=13824,H=40,C=128,N=40; // width, FFN width, heads, a head's width, blocks
constexpr int64_t text_tokens=512,image_tokens=257;
constexpr uint64_t pack_bytes=9095102464ull;
[[noreturn]] inline void fail(const std::string& s){throw std::runtime_error(s);}
inline double since(Clock::time_point p){return std::chrono::duration<double,std::milli>(Clock::now()-p).count();}

// Where the pack's file has them, 40 blocks in a row each: 4-bit values and fp16 scales of a matrix with
// `rows` outputs and `cols` inputs, and fp16 vectors.
struct Matrix{const char* name;int64_t cols,rows;uint64_t values,scales;};
struct Vector{int64_t n;uint64_t at;};
enum{SQ,SK,SV,SO,CQ,CO,UP,DOWN,MAIN};
constexpr Matrix matrices[MAIN]={
 {"self q",D,D,2490368,526778368},{"self k",D,D,592773120,1117061120},{"self v",D,D,1183055872,1707343872},{"self out",D,D,1773338624,2297626624},
 {"cross q",D,D,2364538880,2888826880},{"cross out",D,D,4135387136,4659675136},
 {"FFN up",D,F,5908529152,7324106752},{"FFN down",F,D,7502168064,8917745664}};
constexpr Matrix text_matrices[2]={{"text k",D,D,2954821632,3479109632},{"text v",D,D,3545104384,4069392384}};
constexpr Matrix image_matrices[2]={{"picture k",D,D,4726587392,5250875392},{"picture v",D,D,5316870144,5841158144}};
enum{SQ_B,SK_B,SV_B,SO_B,SQ_N,SK_N,CQ_B,CO_B,CQ_N,N2_W,N2_B,UP_B,DOWN_B,SMALL};
constexpr Vector vectors[SMALL]={{D,592314368},{D,1182597120},{D,1772879872},{D,2363162624},{D,2363621376},{D,2364080128},
 {D,2954362880},{D,4725211136},{D,4725669888},{D,5907611648},{D,5908070400},{F,7501053952},{D,9094692864}};
constexpr uint64_t text_vectors[3]={3544645632,4134928384,4726128640},image_vectors[3]={5316411392,5906694144,5907152896}; // k bias, v bias, k norm
constexpr uint64_t shifts_at=0; // 40 x 6 x 5120

inline size_t q4_bytes(int64_t values){return (size_t)values/32*18;}
// The pack's values (two to a byte in order, 16 bytes per 32) and scales into Q4_0 blocks: the scale,
// then 16 bytes with values j and j + 16 sharing one.
inline void repack(const uint8_t* q,const uint8_t* s,uint8_t* out,size_t n){
 for(size_t b=0;b<n;b++,q+=16,s+=2,out+=18){
  std::memcpy(out,s,2);
#if defined(_M_X64) || defined(__x86_64__)
  const __m128i low=_mm_set1_epi8(15),v=_mm_loadu_si128((const __m128i*)q),w=_mm_srli_si128(v,8);
  const __m128i even=_mm_or_si128(_mm_and_si128(v,low),_mm_slli_epi16(_mm_and_si128(w,low),4));
  const __m128i odd=_mm_or_si128(_mm_and_si128(_mm_srli_epi16(v,4),low),_mm_andnot_si128(low,w));
  _mm_storeu_si128((__m128i*)(out+2),_mm_unpacklo_epi8(even,odd));
#else
  for(int j=0;j<8;j++){out[2+2*j]=(q[j]&15)|((q[j+8]&15)<<4);out[3+2*j]=(q[j]>>4)|(q[j+8]&0xf0);}
#endif
 }
}

struct Context{G c{};Context(size_t bytes){c=ggml_init({bytes,nullptr,true});if(!c)fail("ggml metadata");}~Context(){ggml_free(c);}
 Context(const Context&)=delete;Context& operator=(const Context&)=delete;};
// Tensors in GPU memory of their own.
struct Pool{
 Context c{1024*1024};ggml_backend_buffer_t b{};
 T add(ggml_type type,int64_t n0,int64_t n1=1,int64_t n2=1){return ggml_new_tensor_3d(c.c,type,n0,n1,n2);}
 void place(ggml_backend_t be,const char* what){b=ggml_backend_alloc_ctx_tensors(c.c,be);if(!b)fail(std::string("GPU memory for ")+what);ggml_backend_buffer_clear(b,0);}
 ~Pool(){if(b)ggml_backend_buffer_free(b);}
};
struct Backend{ggml_backend_t b{};~Backend(){if(b)ggml_backend_free(b);}};
struct Alloc{ggml_gallocr_t a{};Alloc(ggml_backend_t be){a=ggml_gallocr_new(ggml_backend_get_default_buffer_type(be));}~Alloc(){ggml_gallocr_free(a);}
 Alloc(const Alloc&)=delete;Alloc& operator=(const Alloc&)=delete;};

// w * h with its sums in 32 bits. With integer dot products they always are; without them ggml's own
// choice is 16 bits, which is 2 % off in one product and 4 % in a block.
inline T product(G g,T w,T h){T y=ggml_mul_mat(g,w,h);ggml_prec_set_acc(y,GGML_PREC_F32);return y;}
// How an attention is computed: with a table of weights, `heads` at a time; exact: its sums in 32 bits.
// (ggml's flash attention needs no table but is 13 times slower for a body: block-bench.cpp.)
struct Way{int64_t heads;bool exact;};
inline T by_head(G g,T t){return ggml_permute(g,t,0,2,1,3);} // [C, H, tokens] <-> [C, tokens, H]
// q: [C, H, L], already divided by sqrt(C). k: [C, tokens, H], v: [tokens, C, H], fp16. Gives [D, L].
inline T attend(G g,T q,T k,T v,Way way){
 const int64_t L=q->ne[2];
 T qq=ggml_cont(g,by_head(g,q)),all=nullptr;
 auto times=[&](T a,T b){T y=ggml_mul_mat(g,a,b);if(way.exact)ggml_prec_set_acc(y,GGML_PREC_F32);return y;};
 for(int64_t h=0;h<H;h+=way.heads){
  auto part=[&](T t){return way.heads==H?t:ggml_view_3d(g,t,t->ne[0],t->ne[1],way.heads,t->nb[1],t->nb[2],h*t->nb[2]);};
  T w=ggml_soft_max_inplace(g,times(part(k),part(qq))),y=times(part(v),w);
  all=all?ggml_concat(g,all,y,2):y;
 }
 return ggml_reshape_2d(g,ggml_cont(g,by_head(g,all)),D,L);
}

struct Stack{
 using File=std::filesystem::path;
 static inline int count=N; // fewer blocks in blocks-test only
 File file;const std::atomic<int>* cancel;
 Backend be;
 std::unique_ptr<Pool> big[MAIN],little,keys,image_big;
 T w[MAIN][N]{},s[SMALL][N]{},turn{};
 // The cross attention's keys and values: they depend only on the text and the picture.
 struct Half{const char* name;int64_t tokens;T k[N]{},v[N]{};std::vector<uint16_t> made_from;};
 Half text{"text",text_tokens},image{"picture",image_tokens};
 T image_w[2][N]{};
 std::vector<uint16_t> shifts;
 // What depends on the number of tokens.
 int64_t L=0;std::unique_ptr<Pool> io;T x{},co{},si{},e{};
 std::unique_ptr<Context> graphs;std::unique_ptr<Alloc> work;ggml_cgraph* graph[N]{};
 int expecting=0;double spent=0;int ran=0;

 void going()const{if(cancel&&*cancel)fail("no longer wanted");}
 static int env(const char* name,int otherwise){const char* v=std::getenv(name);return v&&*v?std::atoi(v):otherwise;}

 // device: ggml's index. words: the first part's 512 text tokens (fp16) or null, to have their keys ready.
 Stack(int device,const File& weights,int64_t tokens,const uint16_t* words,bool picture,const std::atomic<int>* cancel):file(weights),cancel(cancel){
  const auto t0=Clock::now();
  std::error_code ec;if(std::filesystem::file_size(file,ec)!=pack_bytes||ec)fail("the pack's weights are missing");
  be.b=ggml_backend_vk_init(device);if(!be.b)fail("ggml Vulkan");
  little=std::make_unique<Pool>();
  for(int j=0;j<SMALL;j++)for(auto& t:s[j])t=little->add(GGML_TYPE_F32,vectors[j].n);
  turn=little->add(GGML_TYPE_F32,C,C);little->place(be.b,"the small weights");
  load_small();
  keys=std::make_unique<Pool>();
  for(Half* h:{&text,&image})for(int i=0;i<count;i++){h->k[i]=keys->add(GGML_TYPE_F16,C,h->tokens,H);h->v[i]=keys->add(GGML_TYPE_F16,h->tokens,C,H);}
  keys->place(be.b,"the attention keys");
  if(words)make_text(words);
  const double keys_ms=since(t0);
  load_big();
  if(picture)load_image();
  const double load_ms=since(t0)-keys_ms;
  const auto t1=Clock::now();
  check();grid(tokens);
  // Windows can put weights outside the card's own memory: right answers, many times slower.
  double ms=block_ms();
  if(ms>slow_ms()){
   fprintf(stderr,"Blocks: one takes %.0f ms, so the weights are not all in VRAM; loading them again\n",ms);
   const bool again=!!image_big;image_big.reset();for(auto& p:big)p.reset();
   load_big();if(again)load_image();
   graphs.reset();L=0;grid(tokens);ms=block_ms();
   if(ms>slow_ms())fail("the weights stay outside VRAM");
  }
  fprintf(stderr,"Blocks open: text keys %.0f ms, weights %.0f ms, checks %.0f ms; one block %.0f ms\n",keys_ms,load_ms,since(t1),ms);
 }

 void read(std::ifstream& f,uint64_t at,void* to,size_t n)const{if(!f.seekg((std::streamoff)at)||!f.read((char*)to,(std::streamsize)n))fail("read the pack's weights");}
 std::vector<float> halves(std::ifstream& f,uint64_t at,int64_t n)const{
  std::vector<ggml_fp16_t> h(n);read(f,at,h.data(),n*2);std::vector<float> v(n);ggml_fp16_to_fp32_row(h.data(),v.data(),n);return v;
 }
 static void put(T t,const std::vector<float>& v){ggml_backend_tensor_set(t,v.data(),0,v.size()*4);}
 void load_small(){
  std::ifstream f(file,std::ios::binary);
  for(int j=0;j<SMALL;j++)for(int i=0;i<count;i++){
   auto v=halves(f,vectors[j].at+(uint64_t)i*vectors[j].n*2,vectors[j].n);
   // Queries carry the attention's scale, so its products stay small in 16 bits as well.
   if(j==SQ_N||j==CQ_N)for(auto& a:v)a/=std::sqrt((float)C);
   put(s[j][i],v);
  }
  shifts.resize(N*6*D);read(f,shifts_at,shifts.data(),shifts.size()*2);
  std::vector<float> m(C*C);for(int64_t j=0;j<C;j+=2){m[j*C+j+1]=-1;m[(j+1)*C+j]=1;} // pairs (a, b) -> (-b, a)
  put(turn,m);
 }

 struct Job{const Matrix* m;int i;T to;};
 // Reads and repacks on a few threads; this one hands the results to the GPU.
 void load(const std::vector<Job>& jobs){
  struct Slot{std::vector<uint8_t> q,s,out;size_t job=0;};
  const int workers=std::clamp((int)std::thread::hardware_concurrency()/2,1,4);
  std::vector<Slot> slots(workers*2);
  std::vector<Slot*> free,full;for(auto& a:slots)free.push_back(&a);
  std::mutex m;std::condition_variable changed;size_t next=0;bool ending=false;std::exception_ptr bad;
  auto worker=[&]{
   try{
    std::ifstream f(file,std::ios::binary);
    for(;;){
     Slot* a;
     {std::unique_lock<std::mutex> l(m);changed.wait(l,[&]{return ending||next==jobs.size()||!free.empty();});
      if(ending||next==jobs.size())return;
      a=free.back();free.pop_back();a->job=next++;}
     const Job& j=jobs[a->job];const size_t n=j.m->cols*j.m->rows/32;
     a->q.resize(n*16);a->s.resize(n*2);a->out.resize(n*18);
     read(f,j.m->values+(uint64_t)j.i*n*16,a->q.data(),n*16);read(f,j.m->scales+(uint64_t)j.i*n*2,a->s.data(),n*2);
     repack(a->q.data(),a->s.data(),a->out.data(),n);
     {std::lock_guard<std::mutex> l(m);full.push_back(a);}changed.notify_all();
    }
   }catch(...){std::lock_guard<std::mutex> l(m);if(!bad)bad=std::current_exception();ending=true;changed.notify_all();}
  };
  std::vector<std::thread> team;
  struct Join{std::vector<std::thread>& t;std::mutex& m;std::condition_variable& c;bool& e;~Join(){{std::lock_guard<std::mutex> l(m);e=true;}c.notify_all();for(auto& a:t)a.join();}} join{team,m,changed,ending};
  for(int i=0;i<workers;i++)team.emplace_back(worker);
  for(size_t done=0;done<jobs.size();done++){
   Slot* a;
   {std::unique_lock<std::mutex> l(m);changed.wait(l,[&]{return bad||!full.empty();});if(bad)std::rethrow_exception(bad);a=full.back();full.pop_back();}
   going();
   ggml_backend_tensor_set(jobs[a->job].to,a->out.data(),0,a->out.size());
   {std::lock_guard<std::mutex> l(m);free.push_back(a);}changed.notify_all();
  }
 }
 void load_big(){
  std::vector<Job> jobs;
  for(int j=0;j<MAIN;j++){
   big[j]=std::make_unique<Pool>();
   for(int i=0;i<count;i++){w[j][i]=big[j]->add(GGML_TYPE_Q4_0,matrices[j].cols,matrices[j].rows);jobs.push_back({&matrices[j],i,w[j][i]});}
   big[j]->place(be.b,matrices[j].name);
  }
  load(jobs);
 }
 void load_image(){
  if(image_big)return;
  auto p=std::make_unique<Pool>();std::vector<Job> jobs;
  for(int j=0;j<2;j++)for(int i=0;i<count;i++){image_w[j][i]=p->add(GGML_TYPE_Q4_0,D,D);jobs.push_back({&image_matrices[j],i,image_w[j][i]});}
  p->place(be.b,"the picture's weights");load(jobs);image_big=std::move(p);
 }

 void compute(ggml_cgraph* gr,const char* what){
  if(ggml_backend_graph_compute(be.b,gr)!=GGML_STATUS_SUCCESS)fail(std::string("GPU: ")+what);
  ggml_backend_synchronize(be.b);
 }
 void supported(ggml_cgraph* gr){for(int i=0;i<ggml_graph_n_nodes(gr);i++){T n=ggml_graph_node(gr,i);if(!ggml_backend_supports_op(be.b,n))fail(std::string("unsupported: ")+ggml_op_name(n->op));}}
 // One graph run once: `build` makes it, `before` fills its inputs, `after` reads the result.
 template<class B,class I,class O> void once(const char* what,B build,I before,O after){
  Context c(1024*1024);Alloc a(be.b);T out=build(c.c);
  ggml_cgraph* gr=ggml_new_graph(c.c);ggml_build_forward_expand(gr,out);supported(gr);
  if(!ggml_gallocr_alloc_graph(a.a,gr))fail(std::string("work buffer: ")+what);
  before();compute(gr,what);after(out);
 }
 // CCM_BLOCK_FINE, to compare: bit j keeps matrix j away from integer dot products (they round the tokens
 // to 8 bits as well): 63 the attention's, 192 the FFN's.
 T lin(G g,int j,int i,T h,T bias){if(env("CCM_BLOCK_FINE",0)>>j&1)h=ggml_cast(g,h,GGML_TYPE_F16);return lin(g,w[j][i],h,bias);}
 static T lin(G g,T w,T h,T bias){return ggml_add(g,product(g,w,h),bias);}

 // from: fp16 tokens. weight(j, i): the matrix for keys (0) or values (1) of block i, on the GPU by then.
 template<class W> void make(Half& h,const uint16_t* from,const uint64_t* at,W weight){
  h.made_from.clear(); // nothing valid until all 40 are done
  std::ifstream f(file,std::ios::binary);
  Pool in;T ctx=in.add(GGML_TYPE_F32,D,h.tokens),kb=in.add(GGML_TYPE_F32,D),vb=in.add(GGML_TYPE_F32,D),kn=in.add(GGML_TYPE_F32,D);in.place(be.b,"a context");
  std::vector<float> v(D*h.tokens);ggml_fp16_to_fp32_row((const ggml_fp16_t*)from,v.data(),v.size());put(ctx,v);
  Context c(4*1024*1024);Alloc a(be.b);
  for(int i=0;i<count;i++){
   going();
   put(kb,halves(f,at[0]+(uint64_t)i*D*2,D));put(vb,halves(f,at[1]+(uint64_t)i*D*2,D));put(kn,halves(f,at[2]+(uint64_t)i*D*2,D));
   T wk=weight(0,i),wv=weight(1,i);G g=c.c;
   auto heads=[&](T t){return ggml_reshape_3d(g,t,C,H,h.tokens);};
   T k=heads(ggml_mul(g,ggml_rms_norm(g,lin(g,wk,ctx,kb),1e-6f),kn)),val=heads(lin(g,wv,ctx,vb));
   ggml_cgraph* gr=ggml_new_graph_custom(g,64,false);
   ggml_build_forward_expand(gr,ggml_cpy(g,by_head(g,k),h.k[i]));
   ggml_build_forward_expand(gr,ggml_cpy(g,ggml_permute(g,val,1,2,0,3),h.v[i]));
   if(!i)supported(gr);
   if(!ggml_gallocr_alloc_graph(a.a,gr))fail("work buffer: keys");
   compute(gr,"keys");
  }
  h.made_from.assign(from,from+D*h.tokens);
 }
 static bool same(const Half& h,const uint16_t* p){return h.made_from.size()==(size_t)(D*h.tokens)&&!std::memcmp(h.made_from.data(),p,h.made_from.size()*2);}
 // The text's weights (1.2 GB) pass through room for two blocks' worth.
 void make_text(const uint16_t* from){
  Pool p;T t[2][2];for(auto& a:t)for(auto& b:a)b=p.add(GGML_TYPE_Q4_0,D,D);p.place(be.b,"the text's weights");
  make(text,from,text_vectors,[&](int j,int i){
   if(!j&&i%2==0){std::vector<Job> jobs;for(int b=0;b<2;b++)for(int m=0;m<2;m++)jobs.push_back({&text_matrices[m],i+b,t[b][m]});load(jobs);}
   return t[i%2][j];
  });
 }
 // ctx: 257 picture tokens, then 512 text tokens.
 void ready(const uint16_t* ctx){
  const auto t0=Clock::now();const uint16_t* words=ctx+image_tokens*D;
  const bool new_text=!same(text,words),new_image=!same(image,ctx);
  if(!new_text&&!new_image)return;
  if(new_text)make_text(words);
  const double ms=since(t0);
  if(new_image){load_image();make(image,ctx,image_vectors,[&](int j,int i){return image_w[j][i];});}
  fprintf(stderr,"Attention keys: text %.0f ms, picture %.0f ms\n",ms,since(t0)-ms);
 }

 // Gets ready for this many tokens: a face and a body share all the weights.
 void grid(int64_t tokens){
  if(tokens==L)return;
  graphs.reset();work.reset();io.reset();L=0;expecting=0;
  io=std::make_unique<Pool>();
  x=io->add(GGML_TYPE_F32,D,tokens);co=io->add(GGML_TYPE_F32,C,1,tokens);si=io->add(GGML_TYPE_F32,C,1,tokens);e=io->add(GGML_TYPE_F32,D,6,N);io->place(be.b,"the tokens");
  // As many heads at once as fit a table of 420 MB (10 for a body, all 40 for a face), or of the
  // MB the worker asks for (210 on a 12 GB card: 5 for a body).
  const int64_t table=int64_t(env("CCM_BLOCK_TABLE_MB",420))*1000000;
  int64_t heads=H;while(heads>5&&heads*tokens*tokens*4>table)heads/=2;
  if(const int n=env("CCM_BLOCK_HEADS",0);n>0&&H%n==0)heads=n;
  const bool exact=env("CCM_BLOCK_EXACT",1)!=0;
  graphs=std::make_unique<Context>(N*(ggml_graph_overhead_custom(256,false)+200*ggml_tensor_overhead()));work=std::make_unique<Alloc>(be.b);
  size_t bytes=0;
  for(int i=0;i<count;i++){
   graph[i]=ggml_new_graph_custom(graphs->c,256,false);
   ggml_build_forward_expand(graph[i],ggml_cpy(graphs->c,block(graphs->c,i,tokens,{heads,exact},{H,exact}),x));
   if(!i)supported(graph[i]);
   // All 40 have the same shape, so they share one work buffer.
   if(!ggml_gallocr_alloc_graph(work->a,graph[i]))fail("work buffer");
   const size_t now=ggml_gallocr_get_buffer_size(work->a,0);if(i&&now!=bytes)fail("work buffer changed");bytes=now;
  }
  L=tokens;
  fprintf(stderr,"Blocks: %lld tokens, %lld heads at a time, work buffer %.0f MB\n",(long long)L,(long long)heads,bytes/1e6);
 }
 T block(G g,int i,int64_t n,Way self,Way cross){
  auto E=[&](int j){return ggml_view_1d(g,e,D,(i*6+j)*D*4);};
  auto heads=[&](T t){return ggml_reshape_3d(g,t,C,H,n);};
  auto normed=[&](T t,T by){return ggml_mul(g,ggml_rms_norm(g,t,1e-6f),by);};
  auto rope=[&](T t){T a=heads(t);return ggml_add(g,ggml_mul(g,a,co),ggml_mul(g,heads(ggml_mul_mat(g,turn,ggml_reshape_2d(g,t,C,H*n))),si));};
  auto shifted=[&](T t,int shift,int scale){return ggml_add(g,ggml_mul(g,ggml_norm(g,t,1e-6f),E(scale)),E(shift));}; // (the scales have their 1 already)
  T h=shifted(x,0,1);
  T q=rope(normed(lin(g,SQ,i,h,s[SQ_B][i]),s[SQ_N][i])),k=rope(normed(lin(g,SK,i,h,s[SK_B][i]),s[SK_N][i])),v=heads(lin(g,SV,i,h,s[SV_B][i]));
  T a=attend(g,q,ggml_cast(g,by_head(g,k),GGML_TYPE_F16),ggml_cast(g,ggml_permute(g,v,1,2,0,3),GGML_TYPE_F16),self);
  T y=ggml_add(g,x,ggml_mul(g,lin(g,SO,i,a,s[SO_B][i]),E(2)));
  T m=ggml_add(g,ggml_mul(g,ggml_norm(g,y,1e-6f),s[N2_W][i]),s[N2_B][i]);
  T q2=heads(normed(lin(g,CQ,i,m,s[CQ_B][i]),s[CQ_N][i]));
  T c=ggml_add(g,attend(g,q2,text.k[i],text.v[i],cross),attend(g,q2,image.k[i],image.v[i],cross));
  y=ggml_add(g,y,lin(g,CO,i,c,s[CO_B][i]));
  T f=ggml_gelu(g,lin(g,UP,i,shifted(y,3,4),s[UP_B][i]));
  return ggml_add(g,y,ggml_mul(g,lin(g,DOWN,i,f,s[DOWN_B][i]),E(5)));
 }

 // The GPU against the CPU, on known numbers: a card whose memory or shaders go wrong gives ordinary
 // looking results. Every kind of product (first and last block), and an attention.
 void check(){
  const auto t0=Clock::now();std::ifstream f(file,std::ios::binary);double worst=0;const char* where="";
  auto note=[&](double v,const char* what){if(!(v<=worst)){worst=v;where=what;}};
  constexpr int64_t n=256;const int64_t tokens[]={0,n/2,n-1};
  const auto known=ffn_check::pattern(F*n);
  for(int j=0;j<MAIN;j++)for(int i:{0,count-1}){
   const Matrix& m=matrices[j];T in{};
   once("check a product",[&](G g){in=ggml_new_tensor_2d(g,GGML_TYPE_F32,m.cols,n);return product(g,w[j][i],in);},
    [&]{ggml_backend_tensor_set(in,known.data(),0,m.cols*n*4);},
    [&](T out){
     std::vector<float> got(m.rows*n);ggml_backend_tensor_get(out,got.data(),0,got.size()*4);
     const size_t b=m.cols/32;std::vector<uint8_t> q(b*16),sc(b*2),row(b*18);ffn_check::Error err;
     for(int64_t r:{(int64_t)0,(int64_t)1,m.rows/3,m.rows/2,m.rows-2,m.rows-1}){
      const uint64_t at=((uint64_t)i*m.rows+r)*b;read(f,m.values+at*16,q.data(),q.size());read(f,m.scales+at*2,sc.data(),sc.size());repack(q.data(),sc.data(),row.data(),b);
      for(int64_t t:tokens)err.add(got[t*m.rows+r],ffn_check::dot(row.data(),known.data()+t*m.cols,m.cols));
     }
     note(err.value(),m.name);
    });
  }
  constexpr int64_t keys=512;T q{},k{},v{};const bool exact=env("CCM_BLOCK_EXACT",1)!=0;
  std::vector<ggml_fp16_t> kh(D*keys),vh(D*keys);
  ggml_fp32_to_fp16_row(known.data()+1000,kh.data(),kh.size());ggml_fp32_to_fp16_row(known.data()+700000,vh.data(),vh.size()); // (they overlap: no matter)
  once("check an attention",[&](G g){q=ggml_new_tensor_3d(g,GGML_TYPE_F32,C,H,n);k=ggml_new_tensor_3d(g,GGML_TYPE_F16,C,keys,H);v=ggml_new_tensor_3d(g,GGML_TYPE_F16,keys,C,H);return attend(g,q,k,v,{H,exact});},
   [&]{ggml_backend_tensor_set(q,known.data(),0,D*n*4);ggml_backend_tensor_set(k,kh.data(),0,kh.size()*2);ggml_backend_tensor_set(v,vh.data(),0,vh.size()*2);},
   [&](T out){
    std::vector<float> got(D*n);ggml_backend_tensor_get(out,got.data(),0,got.size()*4);ffn_check::Error err;
    for(int64_t t:tokens)for(int64_t h=0;h<H;h++){
     std::vector<double> p(keys);double top=-1e30,sum=0;
     for(int64_t j=0;j<keys;j++){double d=0;for(int64_t c=0;c<C;c++)d+=(double)known[(t*H+h)*C+c]*ggml_fp16_to_fp32(kh[(h*keys+j)*C+c]);p[j]=d;top=std::max(top,d);}
     for(auto& a:p)sum+=a=std::exp(a-top);
     for(int64_t c=0;c<C;c++){double r=0;for(int64_t j=0;j<keys;j++)r+=p[j]*ggml_fp16_to_fp32(vh[(h*C+c)*keys+j]);err.add(got[(t*H+h)*C+c],r/sum);}
    }
    note(err.value(),"attention");
   });
  fprintf(stderr,"Blocks check: error %.5f (%s) in %.0f ms\n",worst,where,since(t0));
  if(!ffn_check::good(worst))fail(std::string("the GPU's answer differs from the CPU's: ")+where);
 }
 // The least of three, as the encoder may be at work beside it. Touches every buffer of weights.
 double block_ms(){double least=1e9;for(int i=0;i<4&&(i<2||least>slow_ms());i++){const auto t=Clock::now();compute(graph[count-1],"first run");if(i)least=std::min(least,since(t));}return least;}
 double slow_ms()const{return env("CCM_BLOCK_SLOW_MS",(int)(200+600*L/3168));}

 // Block i of a step, in order. Only the first reads x (fp16, like ctx and tproj), only the last writes out.
 void run(int i,const uint16_t* from,const uint16_t* ctx,const uint16_t* tproj,const float* cos,const float* sin,uint16_t* out){
  if(i<0||i>=count||(i&&i!=expecting))fail("block order");
  const auto t0=Clock::now();expecting=-1;
  if(!i){
   ready(ctx);
   std::vector<float> v(D*L);ggml_fp16_to_fp32_row((const ggml_fp16_t*)from,v.data(),v.size());put(x,v);
   ggml_backend_tensor_set(co,cos,0,C*L*4);ggml_backend_tensor_set(si,sin,0,C*L*4);
   std::vector<float> a(N*6*D);
   for(int64_t b=0;b<N;b++)for(int64_t j=0;j<6;j++)for(int64_t d=0;d<D;d++)
    a[(b*6+j)*D+d]=ggml_fp16_to_fp32(shifts[(b*6+j)*D+d])+ggml_fp16_to_fp32(tproj[j*D+d])+(j==1||j==4?1.f:0.f);
   put(e,a);
  }
  compute(graph[i],"block");
  if(i==count-1){std::vector<float> v(D*L);ggml_backend_tensor_get(x,v.data(),0,v.size()*4);ggml_fp32_to_fp16_row(v.data(),(ggml_fp16_t*)out,v.size());}
  spent+=since(t0)/1000;ran++;expecting=i+1;
 }
};
}
