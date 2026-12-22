// Development only: runs blocks.h on inputs from make_blocks_test.py and compares with the pack's own graph.
//   blocks-test [folder of inputs] [stack_w_bs32_lx.bin] [part of the GPU's name] [blocks = 40]
#include "blocks.h"
template<class V> static std::vector<V> load(const std::string& f){std::ifstream s(f,std::ios::binary|std::ios::ate);if(!s)blocks::fail(f);std::vector<V> v((size_t)s.tellg()/sizeof(V));s.seekg(0);s.read((char*)v.data(),v.size()*sizeof(V));return v;}
int main(int c,char** a){
 try{
  if(c<4)blocks::fail("blocks-test folder weights GPU [blocks]");
  const std::string d=std::string(a[1])+"/";const int blocks_to_run=c>4?std::atoi(a[4]):40;int dev=-1;
  for(int i=0;i<ggml_backend_vk_get_device_count();i++){char n[256];ggml_backend_vk_get_device_description(i,n,sizeof n);if(dev<0&&std::string(n).find(a[3])!=std::string::npos)dev=i;}
  if(dev<0)blocks::fail("no such GPU");
  auto x=load<uint16_t>(d+"x.f16"),ctx=load<uint16_t>(d+"ctx.f16"),tp=load<uint16_t>(d+"tproj.f16");auto co=load<float>(d+"cos.f32"),si=load<float>(d+"sin.f32");
  std::atomic<int> cancel{0};blocks::Stack::count=blocks_to_run;const auto t0=blocks::Clock::now();
  blocks::Stack s(dev,a[2],(int64_t)x.size()/blocks::D,ctx.data()+blocks::image_tokens*blocks::D,false,&cancel);
  std::vector<uint16_t> out(x.size());
  // The second time after a turn with another number of tokens, as when a face follows a body.
  for(int turn=0;turn<2;turn++){
  if(turn){const int64_t L=s.L;s.grid(L/2);s.grid(L);}
  for(int i=0;i<(turn?1:blocks_to_run);i++){
   s.run(i,x.data(),ctx.data(),tp.data(),co.data(),si.data(),out.data());
   std::vector<float> got(x.size());ggml_backend_tensor_get(s.x,got.data(),0,got.size()*4);
   std::ifstream there(d+"out"+std::to_string(i)+".f16",std::ios::binary);if(!there){printf("block %d: no answer to compare\n",i);continue;}
   auto want=load<uint16_t>(d+"out"+std::to_string(i)+".f16");ffn_check::Error e;
   for(size_t j=0;j<got.size();j++)e.add(got[j],ffn_check::half(want[j]));
   printf("block %d: difference %.5f%s\n",i,e.value(),turn?" (again, after another size)":"");fflush(stdout);
  }
  if(!turn)for(size_t j=0;j<out.size();j++)if(!std::isfinite(ffn_check::half(out[j])))blocks::fail("the fp16 output is not finite");
  }
  printf("%.1f ms a block, %.1f s in all\n",s.spent*1000/s.ran,blocks::since(t0)/1000);return 0;
 }catch(const std::exception& e){fprintf(stderr,"FAILED: %s\n",e.what());return 1;}
}
