
#define VK_USE_PLATFORM_WIN32_KHR
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <wrl/client.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <DirectML.h>
#include <vulkan/vulkan.h>
#include <vector>
#include <string>
#include <cstdio>
#include <cstring>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <stdexcept>
#include <cmath>
#include <cstdint>
#include <fstream>
#include <future>
#include <memory>
#include "ggml.h"
#include "ggml-backend.h"
#include "ggml-vulkan.h"
#include "ffn-check.h"
#include "blocks.h"
extern "C" __declspec(dllimport) ggml_backend_buffer_t ccm_vk_import_d3d12(size_t,HANDLE,size_t,const uint8_t*);
extern "C" __declspec(dllimport) int ccm_vk_share_barrier(ggml_backend_buffer_t,ggml_backend_buffer_t,bool);
using Microsoft::WRL::ComPtr;
static void fail(const char* s,long n=0){throw std::runtime_error(std::string(s)+": "+std::to_string(n));}
static void hr(HRESULT r,const char* s){if(FAILED(r))fail(s,r);}
static void vk(VkResult r,const char* s){if(r!=VK_SUCCESS)fail(s,r);}
// The Vulkan name of the device with this LUID (the D3D12 adapter's), or "".
static std::string vk_name_for_luid(const uint8_t* uid){
 VkApplicationInfo ai{VK_STRUCTURE_TYPE_APPLICATION_INFO};ai.apiVersion=VK_API_VERSION_1_1;
 VkInstanceCreateInfo ci{VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};ci.pApplicationInfo=&ai;
 VkInstance in{};if(vkCreateInstance(&ci,nullptr,&in)!=VK_SUCCESS)return {};
 uint32_t n=0;vkEnumeratePhysicalDevices(in,&n,nullptr);std::vector<VkPhysicalDevice> ds(n);vkEnumeratePhysicalDevices(in,&n,ds.data());
 std::string name;
 for(auto p:ds){
  VkPhysicalDeviceIDProperties id{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES};
  VkPhysicalDeviceProperties2 pp{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2};pp.pNext=&id;
  vkGetPhysicalDeviceProperties2(p,&pp);
  if(id.deviceLUIDValid&&std::memcmp(id.deviceLUID,uid,VK_LUID_SIZE)==0){name=pp.properties.deviceName;break;}
 }
 vkDestroyInstance(in,nullptr);return name;
}
// The worker's adapter (CCM_FFN_ADAPTER, its DXGI index), else the one with the most
// dedicated VRAM, as the worker picks it.
static ComPtr<IDXGIAdapter1> pick_adapter(DXGI_ADAPTER_DESC1& chosen){
 ComPtr<IDXGIFactory6> f;ComPtr<IDXGIAdapter1> adapter;
 hr(CreateDXGIFactory2(0,IID_PPV_ARGS(&f)),"DXGI");
 int want=-1;if(const char* e=std::getenv("CCM_FFN_ADAPTER"))want=std::atoi(e);
 SIZE_T most=0;
 for(UINT i=0;;i++){
  ComPtr<IDXGIAdapter1> a; auto er=f->EnumAdapters1(i,&a); if(er==DXGI_ERROR_NOT_FOUND)break; hr(er,"adapter");
  DXGI_ADAPTER_DESC1 des{}; hr(a->GetDesc1(&des),"adapter desc");
  if(des.Flags&DXGI_ADAPTER_FLAG_SOFTWARE)continue;
  if(want>=0?(int)i==want:des.DedicatedVideoMemory>most){adapter=a;chosen=des;most=des.DedicatedVideoMemory;}
 }
 if(!adapter)fail("GPU adapter not found");
 return adapter;
}
using Clock=std::chrono::steady_clock;
double since(Clock::time_point p){return std::chrono::duration<double,std::milli>(Clock::now()-p).count();}
struct Handle{HANDLE h{}; ~Handle(){if(h) CloseHandle(h);} };
struct Share {
    ComPtr<ID3D12Resource> dx;
    VkBuffer buf{};
    VkDeviceMemory mem{};
};

using OH=void*;
struct ORT {
 const void* const* a=nullptr;
 const void* const* dml=nullptr;
 HMODULE dml_dll{};
 HMODULE ort_dll{};
 using DXCreate=HRESULT (WINAPI*)(ID3D12Device*,DML_CREATE_DEVICE_FLAGS,REFIID,void**);
 template<class F> F fn(size_t i)const{return reinterpret_cast<F>(const_cast<void*>(a[i]));}
 template<class F> F dm(size_t i)const{return reinterpret_cast<F>(const_cast<void*>(dml[i]));}
 void ok(OH r) const {if(r){
  auto msg=std::string(fn<const char*(WINAPI*)(OH)>(2)(r));
  fn<void(WINAPI*)(OH)>(93)(r);throw std::runtime_error(msg);
 }}
 void rel(int i,OH p) const {if(p)fn<void(WINAPI*)(OH)>(i)(p);}
 ORT(){
  // Rust has already loaded this worker's pinned DirectML and ONNX Runtime.
  // Reuse its single module instance: OrtValue objects cross this DLL boundary.
  if(!GetModuleHandleExW(0,L"onnxruntime.dll",&ort_dll))fail("worker ORT was not loaded",GetLastError());
  wchar_t loaded[MAX_PATH*4]{};
  DWORD n=GetModuleFileNameW(ort_dll,loaded,(DWORD)(sizeof loaded/sizeof *loaded));
  if(!n||n>=sizeof loaded/sizeof *loaded)fail("worker ORT location",GetLastError());
  std::wstring path(loaded,n);
  auto slash=path.find_last_of(L"\\/");
  if(slash==std::wstring::npos)fail("worker ORT directory");
  path.resize(slash+1);
  dml_dll=LoadLibraryExW((path+L"DirectML.dll").c_str(),nullptr,LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_SYSTEM32);
  if(!dml_dll)fail("load worker DirectML",GetLastError());
  struct Base{ const void* const* (WINAPI* get)(uint32_t); const char*(WINAPI* ver)(); };
  auto base=reinterpret_cast<const Base*(WINAPI*)()>(GetProcAddress(ort_dll,"OrtGetApiBase"));
  if(!base)fail("missing ORT API");
  auto b=base();a=b->get(22);printf("Installed ORT %s\n",b->ver());
  if(!a||std::strcmp(b->ver(),"1.22.1")!=0)fail("unexpected runtime");
  const void* vv{};
  ok(fn<OH(WINAPI*)(const char*,uint32_t,const void**)>(195)("DML",22,&vv));
  dml=reinterpret_cast<const void* const*>(vv);if(!dml)fail("DML API absent");
 }
 void device(ID3D12Device* dx,IDMLDevice** ret){
  auto fun=reinterpret_cast<DXCreate>(GetProcAddress(dml_dll,"DMLCreateDevice"));if(!fun)fail("pinned DMLCreateDevice absent");
  hr(fun(dx,DML_CREATE_DEVICE_FLAG_NONE,__uuidof(IDMLDevice),reinterpret_cast<void**>(ret)),"pinned DML device");
 }
 struct Session {
  ORT& o;OH env{},ss{},opts{},mi{},ai{},bo{},av{},bv{},bind{};
  Session(ORT& o,IDMLDevice* ml,ID3D12CommandQueue* q,ID3D12Resource* a,ID3D12Resource* b,uint64_t bytes):o(o){
   o.ok(o.fn<OH(WINAPI*)(int,const char*,OH*)>(3)(3,"interop",&env));
   o.ok(o.fn<OH(WINAPI*)(OH*)>(10)(&opts));
   o.ok(o.fn<OH(WINAPI*)(OH)>(17)(opts));
   o.ok(o.fn<OH(WINAPI*)(OH,int)>(13)(opts,0));
   o.ok(o.fn<OH(WINAPI*)(OH,int)>(24)(opts,2));
   o.ok(o.fn<OH(WINAPI*)(OH,const char*,const char*)>(130)(opts,"session.disable_cpu_ep_fallback","1"));
   o.ok(o.dm<OH(WINAPI*)(OH,IDMLDevice*,ID3D12CommandQueue*)>(1)(opts,ml,q));
   auto name=L"ort-add-"+std::to_wstring(bytes)+L".onnx";
   o.ok(o.fn<OH(WINAPI*)(OH,const wchar_t*,OH,OH*)>(7)(env,name.c_str(),opts,&ss));
   o.ok(o.fn<OH(WINAPI*)(const char*,int,int,int,OH*)>(68)("DML",0,0,0,&mi));
   o.ok(o.dm<OH(WINAPI*)(ID3D12Resource*,OH*)>(2)(a,&ai));
   o.ok(o.dm<OH(WINAPI*)(ID3D12Resource*,OH*)>(2)(b,&bo));
   int64_t dims[]={1,1,1,(int64_t)(bytes/4)};
   auto tensor=o.fn<OH(WINAPI*)(OH,OH,size_t,const int64_t*,size_t,int,OH*)>(49);
   o.ok(tensor(mi,ai,bytes,dims,4,1,&av));o.ok(tensor(mi,bo,bytes,dims,4,1,&bv));
   o.ok(o.fn<OH(WINAPI*)(OH,OH*)>(134)(ss,&bind));
   o.ok(o.fn<OH(WINAPI*)(OH,const char*,OH)>(136)(bind,"x",av));
   o.ok(o.fn<OH(WINAPI*)(OH,const char*,OH)>(137)(bind,"y",bv));
  }
  void execute(){
   o.ok(o.fn<OH(WINAPI*)(OH,OH,OH)>(133)(ss,nullptr,bind));
   o.ok(o.fn<OH(WINAPI*)(OH)>(203)(bind));
  }
  ~Session(){
   o.rel(135,bind);o.rel(96,av);o.rel(96,bv);
   if(ai)o.dm<OH(WINAPI*)(OH)>(3)(ai);if(bo)o.dm<OH(WINAPI*)(OH)>(3)(bo);
   o.rel(94,mi);o.rel(95,ss);o.rel(100,opts);o.rel(92,env);
  }
 };
};

struct Test {
 ORT ort;
 ComPtr<IDXGIAdapter1> adapter;
 ComPtr<ID3D12Device> d;
 ComPtr<ID3D12CommandQueue> dq;
 ComPtr<ID3D12CommandAllocator> da;
 ComPtr<ID3D12GraphicsCommandList> dc;
 ComPtr<ID3D12Fence> df;
 Handle fe;
 uint64_t tag=0;
 ComPtr<IDMLDevice> ml;
 ComPtr<IDMLCommandRecorder> rec;
 VkInstance vi{};VkPhysicalDevice phys{};VkDevice vd{};VkQueue vq{};VkCommandPool pool{};VkCommandBuffer vc{};VkFence vf{};
 uint32_t fam=0;
 PFN_vkGetMemoryWin32HandlePropertiesKHR memprop{};
 VkPhysicalDeviceMemoryProperties mp{};
 Test(){
  DXGI_ADAPTER_DESC1 chosen{};
  adapter=pick_adapter(chosen);
  printf("D3D12: %ls\n",chosen.Description);fflush(stdout);
  hr(D3D12CreateDevice(adapter.Get(),D3D_FEATURE_LEVEL_12_0,IID_PPV_ARGS(&d)),"D3D12");
  D3D12_COMMAND_QUEUE_DESC qd{};qd.Type=D3D12_COMMAND_LIST_TYPE_DIRECT;
  // To measure: on a compute queue the desktop's drawing may run beside ours (CCM_FFN_QUEUE=compute).
  if(const char* e=std::getenv("CCM_FFN_QUEUE"))if(!std::strcmp(e,"compute"))qd.Type=D3D12_COMMAND_LIST_TYPE_COMPUTE;
  hr(d->CreateCommandQueue(&qd,IID_PPV_ARGS(&dq)),"D3D queue");
  hr(d->CreateCommandAllocator(qd.Type,IID_PPV_ARGS(&da)),"D3D allocator");
  hr(d->CreateCommandList(0,qd.Type,da.Get(),nullptr,IID_PPV_ARGS(&dc)),"D3D command list");
  hr(dc->Close(),"close initial list");
  hr(d->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&df)),"D3D fence");
  fe.h=CreateEventW(nullptr,FALSE,FALSE,nullptr);if(!fe.h)fail("event");
  ort.device(d.Get(),ml.GetAddressOf());
  hr(ml->CreateCommandRecorder(IID_PPV_ARGS(&rec)),"DML recorder");
 }
 ~Test()=default;
 ComPtr<ID3D12Resource> resource(uint64_t bytes,D3D12_HEAP_TYPE type,D3D12_RESOURCE_STATES state,bool share,bool uav){
  D3D12_HEAP_PROPERTIES hp{};hp.Type=type;hp.CreationNodeMask=1;hp.VisibleNodeMask=1;
  D3D12_RESOURCE_DESC rd{};rd.Dimension=D3D12_RESOURCE_DIMENSION_BUFFER;rd.Width=bytes;rd.Height=1;rd.DepthOrArraySize=1;rd.MipLevels=1;rd.SampleDesc.Count=1;rd.Layout=D3D12_TEXTURE_LAYOUT_ROW_MAJOR;rd.Flags=uav?D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS:D3D12_RESOURCE_FLAG_NONE;
  ComPtr<ID3D12Resource> r;hr(d->CreateCommittedResource(&hp,share?D3D12_HEAP_FLAG_SHARED:D3D12_HEAP_FLAG_NONE,&rd,state,nullptr,IID_PPV_ARGS(&r)),"allocate D3D buffer");return r;
 }
 Share share(uint64_t sz){
  Share s;s.dx=resource(sz,D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_STATE_COMMON,true,true);
  Handle h;hr(d->CreateSharedHandle(s.dx.Get(),nullptr,GENERIC_ALL,nullptr,&h.h),"share handle");
  VkExternalMemoryBufferCreateInfo ex{VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO};ex.handleTypes=VK_EXTERNAL_MEMORY_HANDLE_TYPE_D3D12_RESOURCE_BIT;
  VkBufferCreateInfo bi{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};bi.pNext=&ex;bi.size=sz;bi.usage=VK_BUFFER_USAGE_TRANSFER_SRC_BIT|VK_BUFFER_USAGE_TRANSFER_DST_BIT|VK_BUFFER_USAGE_STORAGE_BUFFER_BIT;bi.sharingMode=VK_SHARING_MODE_EXCLUSIVE;
  vk(vkCreateBuffer(vd,&bi,nullptr,&s.buf),"shared buffer");
  VkMemoryRequirements req{};vkGetBufferMemoryRequirements(vd,s.buf,&req);
  VkMemoryWin32HandlePropertiesKHR pp{VK_STRUCTURE_TYPE_MEMORY_WIN32_HANDLE_PROPERTIES_KHR};
  vk(memprop(vd,VK_EXTERNAL_MEMORY_HANDLE_TYPE_D3D12_RESOURCE_BIT,h.h,&pp),"handle property");
  int mt=-1;for(uint32_t i=0;i<mp.memoryTypeCount;i++)if((req.memoryTypeBits&pp.memoryTypeBits&(1u<<i))&&(mp.memoryTypes[i].propertyFlags&VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)&&!(mp.memoryTypes[i].propertyFlags&VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT)){mt=i;break;}
  if(mt<0)fail("no device-only Vulkan memory type");
  auto flags=mp.memoryTypes[mt].propertyFlags;
  printf("memory type=%d DEVICE_LOCAL=1 HOST_VISIBLE=0 flags=%u, size=%llu\n",mt,flags,(unsigned long long)req.size);
  VkMemoryDedicatedAllocateInfo mo{VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO};mo.buffer=s.buf;
  VkImportMemoryWin32HandleInfoKHR im{VK_STRUCTURE_TYPE_IMPORT_MEMORY_WIN32_HANDLE_INFO_KHR};im.pNext=&mo;im.handleType=VK_EXTERNAL_MEMORY_HANDLE_TYPE_D3D12_RESOURCE_BIT;im.handle=h.h;
  VkMemoryAllocateInfo al{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};al.pNext=&im;al.allocationSize=req.size;al.memoryTypeIndex=(uint32_t)mt;
  vk(vkAllocateMemory(vd,&al,nullptr,&s.mem),"import D3D12 resource");vk(vkBindBufferMemory(vd,s.buf,s.mem,0),"bind shared buffer");
  return s;
 }
 void clear(Share& s){vkDestroyBuffer(vd,s.buf,nullptr);vkFreeMemory(vd,s.mem,nullptr);}
 void openDX(){hr(da->Reset(),"allocator reset");hr(dc->Reset(da.Get(),nullptr),"list reset");}
 void doneDX(){
  hr(dc->Close(),"close command list");ID3D12CommandList* l[]={dc.Get()};dq->ExecuteCommandLists(1,l);
  hr(dq->Signal(df.Get(),++tag),"signal DX fence");hr(df->SetEventOnCompletion(tag,fe.h),"DX wait event");
  if(WaitForSingleObject(fe.h,5000)!=WAIT_OBJECT_0)fail("DX fence timeout");
  hr(d->GetDeviceRemovedReason(),"D3D device status");
 }
 void dxbar(ID3D12Resource* r,D3D12_RESOURCE_STATES from,D3D12_RESOURCE_STATES to){
  D3D12_RESOURCE_BARRIER b{};b.Type=D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;b.Transition={r,D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,from,to};dc->ResourceBarrier(1,&b);
 }
 void openVK(){
  vk(vkResetFences(vd,1,&vf),"reset VK fence");vk(vkResetCommandBuffer(vc,0),"reset VK cmd");
  VkCommandBufferBeginInfo bi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};bi.flags=VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;vk(vkBeginCommandBuffer(vc,&bi),"begin VK cmd");
 }
 void doneVK(){
  vk(vkEndCommandBuffer(vc),"end VK cmd");VkSubmitInfo si{VK_STRUCTURE_TYPE_SUBMIT_INFO};si.commandBufferCount=1;si.pCommandBuffers=&vc;
  vk(vkQueueSubmit(vq,1,&si,vf),"submit VK");vk(vkWaitForFences(vd,1,&vf,VK_TRUE,5000000000ull),"wait VK");
 }
 void vkbar(Share& s,bool acquire,VkAccessFlags access){
  VkBufferMemoryBarrier b{VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER};b.srcAccessMask=acquire?0:access;b.dstAccessMask=acquire?access:0;
  b.srcQueueFamilyIndex=acquire?VK_QUEUE_FAMILY_EXTERNAL:fam;b.dstQueueFamilyIndex=acquire?fam:VK_QUEUE_FAMILY_EXTERNAL;b.buffer=s.buf;b.offset=0;b.size=VK_WHOLE_SIZE;
  vkCmdPipelineBarrier(vc,acquire?VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT:VK_PIPELINE_STAGE_TRANSFER_BIT,acquire?VK_PIPELINE_STAGE_TRANSFER_BIT:VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT,0,0,nullptr,1,&b,0,nullptr);
 }


};
struct Buf { ggml_backend_buffer_t b{}; ~Buf(){if(b)ggml_backend_buffer_free(b);} };
struct BG { ggml_backend_t b{}; ~BG(){if(b)ggml_backend_free(b);} };
struct CG { ggml_context* c{}; ~CG(){if(c)ggml_free(c);} };
struct Runtime {
 ORT& o; Test& t; OH env{},mi{};
 Runtime(Test& t):o(t.ort),t(t){
  o.ok(o.fn<OH(WINAPI*)(int,const char*,OH*)>(3)(3,"ccm-hybrid",&env));
  o.ok(o.fn<OH(WINAPI*)(const char*,int,int,int,OH*)>(68)("DML",0,0,0,&mi));
 }
 ~Runtime(){o.rel(94,mi);o.rel(92,env);}
};
struct Value {
 Runtime& r; ComPtr<ID3D12Resource> dx; Handle handle; OH token{},v{};uint64_t bytes{};
 Value(Runtime& r,std::initializer_list<int64_t> shape,int dtype,bool exported):r(r) {
  bytes=(dtype==1)?4:2;
  for(auto x:shape)bytes*=x;
  dx=r.t.resource(bytes,D3D12_HEAP_TYPE_DEFAULT,D3D12_RESOURCE_STATE_COMMON,exported,true);
  auto& o=r.o;
  o.ok(o.dm<OH(WINAPI*)(ID3D12Resource*,OH*)>(2)(dx.Get(),&token));
  o.ok(o.fn<OH(WINAPI*)(OH,OH,size_t,const int64_t*,size_t,int,OH*)>(49)(r.mi,token,bytes,shape.begin(),shape.size(),dtype,&v));
  if(exported)hr(r.t.d->CreateSharedHandle(dx.Get(),nullptr,GENERIC_ALL,nullptr,&handle.h),"create shared tensor");
 }
 ~Value(){r.o.rel(96,v);if(token)r.o.dm<OH(WINAPI*)(OH)>(3)(token);}
};
// Set while nobody waits for an open any more: it ends at its next step instead of loading it all.
static std::atomic<int> cancelled{0};
static void going(){if(cancelled)fail("no longer wanted");}
struct Stage {
 Runtime& r;OH s{},b{};
 Stage(Runtime& rt,const std::wstring& path):r(rt){
  going();
  auto& o=r.o;OH opts{};o.ok(o.fn<OH(WINAPI*)(OH*)>(10)(&opts));
  try {
   o.ok(o.fn<OH(WINAPI*)(OH)>(17)(opts));o.ok(o.fn<OH(WINAPI*)(OH,int)>(13)(opts,0));
   o.ok(o.fn<OH(WINAPI*)(OH,int)>(23)(opts,99));o.ok(o.fn<OH(WINAPI*)(OH,int)>(24)(opts,4));
   o.ok(o.fn<OH(WINAPI*)(OH,const char*,const char*)>(130)(opts,"ep.dml.disable_graph_fusion","1"));
   o.ok(o.dm<OH(WINAPI*)(OH,IDMLDevice*,ID3D12CommandQueue*)>(1)(opts,r.t.ml.Get(),r.t.dq.Get()));
   o.ok(o.fn<OH(WINAPI*)(OH,const wchar_t*,OH,OH*)>(7)(r.env,path.c_str(),opts,&s));
   o.ok(o.fn<OH(WINAPI*)(OH,OH*)>(134)(s,&b));
  }catch(...){o.rel(100,opts);o.rel(95,s);s=nullptr;throw;}
  o.rel(100,opts);
 }
 void in(const char* n,OH x){r.o.ok(r.o.fn<OH(WINAPI*)(OH,const char*,OH)>(136)(b,n,x));}
 void out(const char* n,OH x){r.o.ok(r.o.fn<OH(WINAPI*)(OH,const char*,OH)>(137)(b,n,x));}
 void run(){r.o.ok(r.o.fn<OH(WINAPI*)(OH,OH,OH)>(133)(s,nullptr,b));r.o.ok(r.o.fn<OH(WINAPI*)(OH)>(203)(b));}
 ~Stage(){r.o.rel(135,b);r.o.rel(95,s);}
};
static bool there(const std::wstring& f){return GetFileAttributesW(f.c_str())!=INVALID_FILE_ATTRIBUTES;}
// The cross attention's keys and values, 40 blocks, on the GPU (0.63 GB). They depend only on the
// text and the picture, so they are made when those change: the picture's once a part, the
// text's once for as long as it stays the same. The text's weights (1.2 GB) leave again.
struct Keys {
 static constexpr int64_t text_tokens=512,image_tokens=257;
 struct Half {
  const wchar_t* file;std::string k,v;int64_t tokens;
  std::vector<char> made_from;std::vector<std::unique_ptr<Value>> kv; // k, v of block 0, of block 1, ...
 };
 Runtime& r;std::wstring dir;OH cpu{};
 Half text{L"keys_text.onnx","text_k","text_v",text_tokens},image{L"keys_image.onnx","image_k","image_v",image_tokens};
 std::unique_ptr<Stage> image_stage;
 static bool usable(const std::wstring& dir,int l){
  return there(dir+L"\\keys_text.onnx")&&there(dir+L"\\keys_image.onnx")&&there(prefix(dir,l));
 }
 static std::wstring prefix(const std::wstring& dir,int l){return dir+L"\\stack_"+std::to_wstring(l)+L"_prefix-kv.onnx";}
 Keys(Runtime& rt,const std::wstring& dir):r(rt),dir(dir){
  r.o.ok(r.o.fn<OH(WINAPI*)(int,int,OH*)>(69)(0,0,&cpu));
  for(Half* h:{&text,&image})for(int i=0;i<40;i++){
   h->kv.push_back(std::make_unique<Value>(r,std::initializer_list<int64_t>{1,40,128,h->tokens},10,false));
   h->kv.push_back(std::make_unique<Value>(r,std::initializer_list<int64_t>{1,40,h->tokens,128},10,false));
  }
 }
 ~Keys(){r.o.rel(94,cpu);}
 void make(Half& h,Stage& s,OH ctx,const char* from,size_t bytes){
  h.made_from.clear(); // nothing valid until all 40 are done
  s.in("ctx",ctx);
  for(int64_t i=0;i<40;i++){
   going();
   OH bi{};r.o.ok(r.o.fn<OH(WINAPI*)(OH,void*,size_t,const int64_t*,size_t,int,OH*)>(49)(cpu,&i,sizeof i,nullptr,0,7,&bi));
   try{s.in("bi",bi);s.out(h.k.c_str(),h.kv[2*i]->v);s.out(h.v.c_str(),h.kv[2*i+1]->v);s.run();}catch(...){r.o.rel(96,bi);throw;}
   r.o.rel(96,bi);
  }
  h.made_from.assign(from,from+bytes);
 }
 // ctx: 257 picture tokens, then 512 text tokens, fp16, on the CPU.
 void ready(OH ctx){
  const char* p{};r.o.ok(r.o.fn<OH(WINAPI*)(OH,void**)>(51)(ctx,(void**)&p));
  constexpr size_t token=5120*2,pictures=image_tokens*token,texts=text_tokens*token;
  auto same=[](const Half& h,const char* q,size_t n){return h.made_from.size()==n&&!std::memcmp(h.made_from.data(),q,n);};
  const bool new_text=!same(text,p+pictures,texts),new_image=!same(image,p,pictures);
  if(!new_text&&!new_image)return;
  const auto t0=Clock::now();
  if(new_text){image_stage.reset();Stage s(r,dir+L"\\"+text.file);make(text,s,ctx,p+pictures,texts);}
  const double ms=since(t0);
  if(new_image){
   load_picture();
   make(image,*image_stage,ctx,p,pictures);
  }
  fprintf(stderr,"Attention keys: text %.0f ms, picture %.0f ms\n",ms,since(t0)-ms);
 }
 // The text's keys ahead of the first block. all: 769 tokens like ready's, only the text ones read.
 void prepare(const uint16_t* all){
  constexpr size_t token=5120*2,pictures=image_tokens*token,texts=text_tokens*token;
  const int64_t shape[]={1,image_tokens+text_tokens,5120};const auto t0=Clock::now();
  {
   OH ctx{};r.o.ok(r.o.fn<OH(WINAPI*)(OH,void*,size_t,const int64_t*,size_t,int,OH*)>(49)(cpu,(void*)all,pictures+texts,shape,3,10,&ctx));
   try{Stage s(r,dir+L"\\"+text.file);make(text,s,ctx,(const char*)all+pictures,texts);}catch(...){r.o.rel(96,ctx);throw;}
   r.o.rel(96,ctx);
  }
  fprintf(stderr,"Attention keys: text %.0f ms ahead\n",since(t0));
 }
 void load_picture(){if(!image_stage)image_stage=std::make_unique<Stage>(r,dir+L"\\"+image.file);}
 void give(Stage& s,int i){for(Half* h:{&text,&image}){s.in(h->k.c_str(),h->kv[2*i]->v);s.in(h->v.c_str(),h->kv[2*i+1]->v);}}
};
// Experimental single-worker, one-shot cache: no sessions or work buffers.
struct CachedWeights {
 std::wstring dir;
 int adapter=-1;
 Buf up,down;
 std::chrono::steady_clock::time_point released;
};
static std::unique_ptr<CachedWeights> pending_weights;
// What the worker holds: one of the two ways to run the 40 blocks.
struct Any {
 // Seconds in attention and the first part, up, GELU, down, the last part (all in the first when
 // ggml does the whole block); and the blocks run.
 double spent[5]{};int ran=0;
 virtual ~Any()=default;
 virtual void calc(int i,OH x,OH ctx,OH tp,OH cos,OH sin,OH bi,OH out)=0;
 virtual bool whole()const{return false;}
 virtual bool grid(int){return false;} // gets ready for another number of tokens, if it can
};
// All of a block in ggml (blocks.h). Its inputs and outputs are plain memory: no D3D12, no DirectML.
struct Whole:Any {
 std::unique_ptr<blocks::Stack> s;
 OH (WINAPI* tensor)(OH,void**){};
 Whole(const wchar_t* pack,int L,const uint16_t* text,bool picture){
  struct Base{const void* const* (WINAPI* get)(uint32_t);const char*(WINAPI* ver)();};
  const HMODULE ort=GetModuleHandleW(L"onnxruntime.dll");
  const auto base=ort?reinterpret_cast<const Base*(WINAPI*)()>(GetProcAddress(ort,"OrtGetApiBase")):nullptr;
  const auto api=base?base()->get(22):nullptr;if(!api)fail("worker ORT was not loaded");
  tensor=reinterpret_cast<decltype(tensor)>(const_cast<void*>(api[51])); // GetTensorMutableData
  DXGI_ADAPTER_DESC1 d{};pick_adapter(d);
  const std::string name=vk_name_for_luid(reinterpret_cast<const uint8_t*>(&d.AdapterLuid));
  int idx=-1,same=0;
  for(int i=0;i<ggml_backend_vk_get_device_count()&&!name.empty();i++){char n[512]{};ggml_backend_vk_get_device_description(i,n,sizeof n);if(name==n){idx=i;same++;}}
  // ggml does not tell two cards of one name apart; the other way does, by the memory they share.
  if(same!=1)fail(same?"two cards of the same name":"Vulkan device of the GPU not found");
  s=std::make_unique<blocks::Stack>(idx,std::filesystem::path(pack)/L"stack_w_bs32_lx.bin",L,text?text+blocks::image_tokens*blocks::D:nullptr,picture,&cancelled);
 }
 template<class V> V* at(OH v)const{void* p{};if(tensor(v,&p)||!p)fail("tensor data");return static_cast<V*>(p);}
 void calc(int i,OH x,OH ctx,OH tp,OH cos,OH sin,OH,OH out)override{
  const auto t0=Clock::now();
  s->run(i,at<uint16_t>(x),at<uint16_t>(ctx),at<uint16_t>(tp),at<float>(cos),at<float>(sin),at<uint16_t>(out));
  spent[0]+=since(t0)/1000;ran++;
 }
 bool whole()const override{return true;}
 bool grid(int L)override{s->grid(L);return true;}
};
struct Hybrid:Any {
 Test t;Runtime r;
 Value px,res,gate,up,gelu,down,act0,act1;
 std::unique_ptr<Keys> keys; // none: the first prefix graphs, which make them in every call
 std::unique_ptr<Stage> prefix,mid,tail;
 BG gg;CG ctx;
 Buf vg0,vg1,vg2,vg3;
 std::unique_ptr<CachedWeights> weights;
 bool cache_on=false, cache_hit=false;
 ggml_cgraph* gup[40]{};ggml_cgraph* gdown[40]{};
 int expecting=0;
 static std::wstring file(const wchar_t* pack,int l,const wchar_t* phase){return std::wstring(pack)+L"\\stack_"+std::to_wstring(l)+L"_"+phase+L".onnx";}
 static void bt(ggml_backend_buffer_t b,ggml_tensor* t,size_t offset=0){
  if(!b||ggml_backend_tensor_alloc(b,t,reinterpret_cast<void*>(reinterpret_cast<uintptr_t>(ggml_backend_buffer_get_base(b))+offset))!=GGML_STATUS_SUCCESS)fail("ggml tensor binding");
 }
 // text: 257 unused tokens, then the first part's text tokens (or null), to make its keys here.
 // picture: load the graph for the pictures' keys too.
 Hybrid(const wchar_t* pack,int L,bool allow_cache,const uint16_t* text=nullptr,bool picture=false):
  r(t),px(r,{1,L,5120},1,true),res(r,{1,L,5120},1,false),gate(r,{1,1,5120},1,false),
  up(r,{1,L,13824},1,true),gelu(r,{1,L,13824},1,true),down(r,{1,L,5120},1,true),act0(r,{1,L,5120},10,false),act1(r,{1,L,5120},10,false),
  // CCM_FFN_CTX=1: the first prefix graphs, to compare with.
  keys(Keys::usable(pack,L)&&!std::getenv("CCM_FFN_CTX")?std::make_unique<Keys>(r,pack):nullptr){
  _putenv_s("GGML_VK_DISABLE_INTEGER_DOT_PRODUCT","1");_putenv_s("GGML_VK_DISABLE_DOT2","1");
  const auto open_start=Clock::now();double graphs_ms=0;
  // The DirectML graphs load beside the FFN's weights. Text keys first: their weights are gone again
  // before the rest is in. (A local: when this constructor fails, it waits here before the members go.)
  const bool serial=std::getenv("CCM_FFN_SERIAL")!=nullptr;
  std::future<void> graphs=std::async(serial?std::launch::deferred:std::launch::async,[&]{
   if(keys&&text)keys->prepare(text);
   prefix=std::make_unique<Stage>(r,keys?Keys::prefix(pack,L):file(pack,L,L"prefix"));
   mid=std::make_unique<Stage>(r,file(pack,L,L"middle"));tail=std::make_unique<Stage>(r,file(pack,L,L"suffix"));
   if(keys&&text&&picture)keys->load_picture();
   graphs_ms=since(open_start);
  });
  if(serial)graphs.get();
  DXGI_ADAPTER_DESC1 d{};hr(t.adapter->GetDesc1(&d),"adapter LUID");
  auto uid=reinterpret_cast<const uint8_t*>(&d.AdapterLuid);
  // The Vulkan device of the same adapter (the shared buffers check the LUID again).
  const std::string vname=vk_name_for_luid(uid);
  int bs=ggml_backend_vk_get_device_count(),idx=-1;bool named=false;
  // Of two cards with one name only the right one takes the shared buffer (it compares the LUID).
  for(int i=0;i<bs&&!vname.empty()&&idx<0;i++){
   char name[512]{};ggml_backend_vk_get_device_description(i,name,sizeof(name));if(vname!=name)continue;
   named=true;vg0.b=ccm_vk_import_d3d12(i,px.handle.h,px.bytes,uid);if(vg0.b)idx=i;
  }
  if(idx<0)fail(named?"shared FFN buffer":"Vulkan device of the GPU not found");
  gg.b=ggml_backend_vk_init(idx);if(!gg.b)fail("ggml init");
  ctx.c=ggml_init({32*1024*1024,nullptr,true});if(!ctx.c)fail("ggml metadata");
  auto imp=[&](Value& v){return ccm_vk_import_d3d12(idx,v.handle.h,v.bytes,uid);};
  vg1.b=imp(up);vg2.b=imp(gelu);vg3.b=imp(down);
  if(!vg0.b||!vg1.b||!vg2.b||!vg3.b)fail("shared FFN buffers");
  cache_on=allow_cache && L==960;
  if(cache_on && pending_weights && pending_weights->dir==pack && pending_weights->adapter==idx
     && std::chrono::steady_clock::now()-pending_weights->released < std::chrono::seconds(15)){
   weights=std::move(pending_weights);
   cache_hit=true;
  } else {
   pending_weights.reset();
   weights=std::make_unique<CachedWeights>();
   weights->dir=pack;weights->adapter=idx;
  }
  const auto weight_start=std::chrono::steady_clock::now();
  auto make=[&](int k,int n,Buf& w,ggml_backend_buffer_t a0,ggml_backend_buffer_t y0,ggml_cgraph** gs,const wchar_t* f){
   auto len=(size_t)n*k/32*18;
   if(!cache_hit)w.b=ggml_backend_buft_alloc_buffer(ggml_backend_vk_buffer_type(idx),len*40);
   if(!w.b)fail("FFN weight allocation");
   std::ifstream data;
   std::vector<char> block;
   if(!cache_hit){
    data.open((std::wstring(pack)+L"\\"+f).c_str(),std::ios::binary);
    if(!data)fail("FFN weight file");
    block.resize(len);
   }
   for(int i=0;i<40;i++){
    going();
    if(!cache_hit && !data.read(block.data(),len))fail("FFN weights length");
    auto wt=ggml_new_tensor_2d(ctx.c,GGML_TYPE_Q4_0,k,n);
    auto a=ggml_new_tensor_2d(ctx.c,GGML_TYPE_F32,k,L);
    auto y=ggml_mul_mat(ctx.c,wt,a);
    bt(w.b,wt,i*len);bt(a0,a);bt(y0,y);
    if(!ggml_backend_supports_op(gg.b,y))fail("unsupported FFN");
    if(!cache_hit)ggml_backend_tensor_set(wt,block.data(),0,len);
    gs[i]=ggml_new_graph(ctx.c);ggml_build_forward_expand(gs[i],y);
   }
  };
  auto load=[&]{
   make(5120,13824,weights->up,vg0.b,vg1.b,gup,L"ffn-up.q4");
   make(13824,5120,weights->down,vg2.b,vg3.b,gdown,L"ffn-down.q4");
  };
  load();
  fprintf(stderr,"FFN weights: %s %.3fs\n",cache_hit?"hit":"upload",
          std::chrono::duration<double>(std::chrono::steady_clock::now()-weight_start).count());
  const double weights_ms=since(open_start);
  if(graphs.valid())graphs.get();
  fprintf(stderr,"Stack open: graphs %.0f ms, FFN weights %.0f ms, both %.0f ms\n",graphs_ms,weights_ms,since(open_start));
  if(!cache_hit){
   verify(pack,L);
   // Seen once: Windows had put the 1.6 GB for "down" outside the card's own memory. The answers were
   // right, but each product took 1266 ms instead of 49, and no memory counter of ours showed it.
   if(outside(L)){
    fprintf(stderr,"FFN weights: a product takes %.0f ms, so they are not in VRAM; loading them again\n",product_ms);
    for(auto w:{&weights->up,&weights->down}){ggml_backend_buffer_free(w->b);w->b=nullptr;}
    ggml_reset(ctx.c);load();verify(pack,L);
    if(outside(L))fail("FFN weights stay outside VRAM, ms",(long)product_ms);
   }
  }
  prefix->out("wide_x",px.v);prefix->out("residual",res.v);prefix->out("gate",gate.v);
  mid->in("wide_up",up.v);mid->out("wide_gelu",gelu.v);
  tail->in("wide_down",down.v);tail->in("_to_copy_11",res.v);tail->in("split_split_5",gate.v);
 }
 ~Hybrid(){
  if(cache_on && !cache_hit && expecting==40){
   weights->released=std::chrono::steady_clock::now();
   pending_weights=std::move(weights);
   puts("FFN cached");fflush(stdout);
  }
 }
 void ffn(Buf& a,Buf& b,ggml_cgraph* g){
  if(ccm_vk_share_barrier(a.b,b.b,true)!=0)fail("acquire FFN");
  if(ggml_backend_graph_compute(gg.b,g)!=GGML_STATUS_SUCCESS)fail("FFN dispatch");
  ggml_backend_synchronize(gg.b);
  if(ccm_vk_share_barrier(a.b,b.b,false)!=0)fail("release FFN");
 }
 // Known numbers through D3D12 -> Vulkan -> D3D12 against the CPU's answer. A card whose shared
 // memory or matrix shaders go wrong gives ordinary looking numbers, so nothing else would tell.
 void verify(const wchar_t* pack,int L){
  const auto start=Clock::now();product_ms=0;
  const double e=std::max({row_error(pack,L"ffn-up.q4",5120,13824,L,px,up,vg0,vg1,gup),
                           row_error(pack,L"ffn-down.q4",13824,5120,L,gelu,down,vg2,vg3,gdown)});
  fprintf(stderr,"FFN check: error %.5f in %.0f ms, slowest product %.0f ms\n",e,since(start),product_ms);
  if(!ffn_check::good(e))fail("FFN check: the GPU's answer differs from the CPU's");
 }
 // The slowest of the products timed in the check. In VRAM: 35 to 50 ms for 3168 tokens on the RX 6950 XT.
 double product_ms=0;
 static double slow_ms(int L){return std::max(150.,400.*L/3168);}
 bool outside(int L)const{return product_ms>slow_ms(L);}
 double row_error(const wchar_t* pack,const wchar_t* f,uint64_t k,uint64_t n,int L,Value& a,Value& y,Buf& va,Buf& vy,ggml_cgraph** gs){
  const uint64_t tokens[]={0,(uint64_t)L/2,(uint64_t)L-1},rows[]={0,1,n/3,n/2,n-2,n-1},in=k*4,out=n*4,row=k/32*18;
  const auto x=ffn_check::pattern(k*3);
  auto put=t.resource(in*3,D3D12_HEAP_TYPE_UPLOAD,D3D12_RESOURCE_STATE_GENERIC_READ,false,false);
  auto get=t.resource(out*3,D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST,false,false);
  void* p{};D3D12_RANGE none{0,0},all{0,(SIZE_T)(out*3)};
  hr(put->Map(0,&none,&p),"check input");std::memcpy(p,x.data(),in*3);put->Unmap(0,nullptr);
  std::ifstream data((std::wstring(pack)+L"\\"+f).c_str(),std::ios::binary);std::vector<uint8_t> w(row);
  double worst=0;
  for(int i:{0,39}){
   t.openDX();for(int c=0;c<3;c++)t.dc->CopyBufferRegion(a.dx.Get(),tokens[c]*in,put.Get(),c*in,in);t.doneDX();
   ffn(va,vy,gs[i]);
   if(i==39){ // compiled by now; the least of three, as the encoder may be at work beside it
    double least=1e9;
    for(int n=0;n<3&&least>slow_ms(L);n++){const auto t0=Clock::now();ffn(va,vy,gs[i]);least=std::min(least,since(t0));}
    product_ms=std::max(product_ms,least);
   }
   t.openDX();for(int c=0;c<3;c++)t.dc->CopyBufferRegion(get.Get(),c*out,y.dx.Get(),tokens[c]*out,out);t.doneDX();
   ffn_check::Error e;
   hr(get->Map(0,&all,&p),"check output");
   std::vector<float> got((float*)p,(float*)p+n*3);get->Unmap(0,&none);
   for(auto r:rows){
    if(!data.seekg((std::streamoff)((i*n+r)*row))||!data.read((char*)w.data(),row))fail("check weights");
    for(int c=0;c<3;c++)e.add(got[c*n+r],ffn_check::dot(w.data(),x.data()+c*k,k));
   }
   if(!ffn_check::good(e.value()))return e.value();
   worst=std::max(worst,e.value());
  }
  return worst;
 }
 void calc(int i,OH x,OH ctx,OH tp,OH cos,OH sin,OH bi,OH out)override{
  if(i<0||i>=40)fail("block index");
  if(i==0)expecting=0;
  if(i!=expecting)fail("block order");
  prefix->in("x",i==0?x:(i%2?act1.v:act0.v));prefix->in("tproj",tp);
  prefix->in("cos",cos);prefix->in("sin",sin);prefix->in("bi",bi);
  auto from=Clock::now();int part=0;
  auto lap=[&]{const auto now=Clock::now();spent[part++]+=std::chrono::duration<double>(now-from).count();from=now;};
  if(!keys)prefix->in("ctx",ctx);
  else{if(i==0)keys->ready(ctx);keys->give(*prefix,i);}
  prefix->run();lap();
  ffn(vg0,vg1,gup[i]);lap();
  mid->in("bi",bi);mid->run();lap();
  ffn(vg2,vg3,gdown[i]);lap();
  tail->in("bi",bi);tail->out("out",i==39?out:(i%2?act0.v:act1.v));tail->run();lap();
  ran++;expecting=i+1;
 }
};
static void* open_stack(const wchar_t* pack,int L,bool cached,const uint16_t* text,bool picture){
 try {
  if((L!=1568&&L!=2888&&L!=3168&&L!=1904&&L!=448&&L!=960)||(cached&&L!=960))fail("unsupported grid");
  // 0: the FFN alone in ggml, the rest in DirectML, as before; 1: whole blocks or nothing (a 12 GB
  // card has no room for the other way).
  const char* e=std::getenv("CCM_BLOCKS");const bool only=e&&!std::strcmp(e,"1");
  if(!e||std::strcmp(e,"0")){
   try{return static_cast<Any*>(new Whole(pack,L,text,picture));}
   catch(const std::exception& e){if(only)throw;going();fprintf(stderr,"Blocks: %s; DirectML does all but the FFN\n",e.what());}
  }
  return static_cast<Any*>(new Hybrid(pack,L,cached,text,picture));
 }catch(const std::exception& e){fprintf(stderr,"FFN open: %s\n",e.what());return nullptr;}
}
extern "C" __declspec(dllexport) void* ccm_ffn_open(const wchar_t* pack,int L){return open_stack(pack,L,false,nullptr,false);}
extern "C" __declspec(dllexport) void* ccm_ffn_open_cached(const wchar_t* pack,int L){return open_stack(pack,L,true,nullptr,false);}
// Either of the above, with the first part's text (see Hybrid) to get ready for.
extern "C" __declspec(dllexport) void* ccm_ffn_open_for(const wchar_t* pack,int L,int cached,const uint16_t* text,int picture){return open_stack(pack,L,cached!=0,text,picture!=0);}
// 1: this one runs whole blocks in ggml and serves any number of tokens (ccm_ffn_grid).
extern "C" __declspec(dllexport) int ccm_ffn_whole(void* h){return static_cast<Any*>(h)->whole();}
extern "C" __declspec(dllexport) int ccm_ffn_grid(void* h,int L){
 try {return static_cast<Any*>(h)->grid(L);}
 catch(const std::exception& e){fprintf(stderr,"Blocks for %d tokens: %s\n",L,e.what());return 0;}
}
extern "C" __declspec(dllexport) void ccm_ffn_cancel_open(int on){cancelled=on;}
extern "C" __declspec(dllexport) void ccm_ffn_clear_cache(){pending_weights.reset();}
extern "C" __declspec(dllexport) int ccm_ffn_run(void* h,int i,OH x,OH ctx,OH tp,OH cos,OH sin,OH bi,OH out){
 try {static_cast<Any*>(h)->calc(i,x,ctx,tp,cos,sin,bi,out);return 0;}
 catch(const std::exception& e){fprintf(stderr,"FFN block %d: %s\n",i,e.what());return 1;}
}
// Seconds since the last call in each of the five parts of a block; returns the blocks run.
extern "C" __declspec(dllexport) int ccm_ffn_times(void* h,double* five){
 auto& x=*static_cast<Any*>(h);const int n=x.ran;
 for(int i=0;i<5;i++){five[i]=x.spent[i];x.spent[i]=0;}
 x.ran=0;return n;
}
extern "C" __declspec(dllexport) void ccm_ffn_close(void* h){delete static_cast<Any*>(h);}
